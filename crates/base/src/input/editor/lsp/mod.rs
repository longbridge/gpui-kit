use anyhow::Result;
use gpui::{App, Context, Hsla, SharedString, Task, Window};
use ropey::Rope;
use std::ops::Range;
use std::rc::Rc;

use crate::input::{EditorMode, InputBaseState, RopeExt};

mod code_actions;
mod completions;
mod definitions;
mod document_colors;
mod document_highlights;
mod hover;
mod inlay_hints;
mod overlay;
mod pointer_modifiers;
mod rename;
mod semantic_tokens;
mod signature_help;
mod snippet;

pub use code_actions::*;
pub use completions::*;
pub use definitions::*;
pub use document_colors::*;
pub use document_highlights::*;
pub use hover::*;
pub use inlay_hints::*;
pub use overlay::*;
pub(crate) use pointer_modifiers::pointer_modifiers;
#[cfg(test)]
pub(crate) use pointer_modifiers::set_test_current_modifiers;
pub use rename::*;
pub use semantic_tokens::*;
pub use signature_help::*;
pub(crate) use snippet::ActiveSnippet;

/// Host hook to show a document when following an LSP location
/// (Go to Definition), modeled after the `window/showDocument` request.
///
/// https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#window_showDocument
///
/// Called before the built-in behavior. Return `true` if the host has shown
/// the document (e.g. opened a docs window for a virtual/external URI);
/// return `false` to fall through to the default handling (`external` URIs
/// open in the browser, anything else jumps within the current document).
pub type ShowDocumentHandler =
    Rc<dyn Fn(&lsp_types::ShowDocumentParams, &mut Window, &mut App) -> bool>;

/// LSP ServerCapabilities
///
/// https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#serverCapabilities
#[non_exhaustive]
pub struct Lsp {
    /// The completion provider.
    pub completion_provider: Option<Rc<dyn CompletionProvider>>,
    /// The code action providers.
    pub code_action_providers: Vec<Rc<dyn CodeActionProvider>>,
    /// The hover provider.
    pub hover_provider: Option<Rc<dyn HoverProvider>>,
    /// The definition provider.
    pub definition_provider: Option<Rc<dyn DefinitionProvider>>,
    /// The document color provider.
    pub document_color_provider: Option<Rc<dyn DocumentColorProvider>>,
    /// The document highlight provider.
    pub document_highlight_provider: Option<Rc<dyn DocumentHighlightProvider>>,
    /// The range semantic tokens provider.
    pub semantic_tokens_provider: Option<Rc<dyn DocumentRangeSemanticTokensProvider>>,
    /// The inlay hint provider.
    pub inlay_hint_provider: Option<Rc<dyn InlayHintProvider>>,
    /// The signature help provider.
    pub signature_help_provider: Option<Rc<dyn SignatureHelpProvider>>,
    /// Renames the symbol at the caret for [`Rename`](crate::input::Rename),
    /// which does nothing without one.
    pub rename_provider: Option<Rc<dyn RenameProvider>>,
    /// Optional host hook to show documents for Go to Definition locations,
    /// following the `window/showDocument` request (see [`ShowDocumentHandler`]).
    ///
    /// https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#window_showDocument
    pub show_document: Option<ShowDocumentHandler>,

    /// Display options for the completion popover.
    pub completion_menu: CompletionMenuOptions,

    /// Decides which bytes of each completion label the menu paints.
    ///
    /// Defaults to [`highlight_prefix`]. Replace it to paint a contiguous
    /// match, a character-by-character match, or ranges the host computed.
    completion_highlighter: Rc<CompletionHighlighter>,

    pub(crate) document_colors: Vec<(lsp_types::Range, Hsla)>,
    /// Cached semantic tokens as absolute position ranges + theme token-type
    /// names. Color is resolved from the name at paint time so theme switches
    /// take effect without a refetch.
    pub(crate) semantic_tokens: Vec<(lsp_types::Range, SharedString)>,
    pub(crate) inlay_hints: InlayHints,
    pub(crate) document_highlights: DocumentHighlights,
    pub(crate) _hover_task: Task<Result<()>>,
    /// The request made by `ShowHover`, cancelled with the popover.
    pub(crate) _show_hover_task: Task<Result<()>>,
    pub(crate) _definition_task: Task<Result<()>>,
    /// The request made by `Rename` or by its field, cancelled with the field.
    pub(crate) _rename_task: Task<Result<()>>,
    pub(crate) _document_color_task: Task<()>,
    pub(crate) _semantic_tokens_task: Task<()>,
    pub(crate) _inlay_hint_task: Task<()>,
    pub(crate) _document_highlight_task: Task<()>,
}

impl Default for Lsp {
    fn default() -> Self {
        Self {
            completion_provider: None,
            code_action_providers: vec![],
            hover_provider: None,
            definition_provider: None,
            document_color_provider: None,
            document_highlight_provider: None,
            completion_menu: CompletionMenuOptions::default(),
            completion_highlighter: Rc::new(highlight_prefix),
            semantic_tokens_provider: None,
            inlay_hint_provider: None,
            signature_help_provider: None,
            rename_provider: None,
            show_document: None,
            document_colors: vec![],
            semantic_tokens: vec![],
            inlay_hints: InlayHints::default(),
            document_highlights: DocumentHighlights::default(),
            _hover_task: Task::ready(Ok(())),
            _show_hover_task: Task::ready(Ok(())),
            _definition_task: Task::ready(Ok(())),
            _rename_task: Task::ready(Ok(())),
            _document_color_task: Task::ready(()),
            _semantic_tokens_task: Task::ready(()),
            _inlay_hint_task: Task::ready(()),
            _document_highlight_task: Task::ready(()),
        }
    }
}

impl Lsp {
    /// Set the completion label highlighter when constructing the LSP configuration.
    pub fn with_completion_highlighter(mut self, highlighter: Rc<CompletionHighlighter>) -> Self {
        self.set_completion_highlighter(highlighter);
        self
    }

    /// Return the completion label highlighter.
    pub fn completion_highlighter(&self) -> &Rc<CompletionHighlighter> {
        &self.completion_highlighter
    }

    /// Replace the completion label highlighter.
    ///
    /// Notify the editor after updating its LSP configuration to repaint an open menu.
    pub fn set_completion_highlighter(&mut self, highlighter: Rc<CompletionHighlighter>) {
        self.completion_highlighter = highlighter;
    }

    /// Update the LSP when the text changes.
    pub(crate) fn update(
        &mut self,
        text: &Rope,
        window: &mut Window,
        cx: &mut Context<InputBaseState<EditorMode>>,
    ) {
        self.update_document_colors(text, window, cx);
        self.update_semantic_tokens(text, window, cx);
        self.update_inlay_hints(text, window, cx);
        // The next layout asks the provider again.
        self.clear_document_highlights();
    }

    /// Reset all LSP states.
    pub(crate) fn reset(&mut self) {
        self.document_colors.clear();
        self.semantic_tokens.clear();
        self.inlay_hints.clear();
        self.clear_document_highlights();
        self._hover_task = Task::ready(Ok(()));
        self._show_hover_task = Task::ready(Ok(()));
        self._definition_task = Task::ready(Ok(()));
        self._rename_task = Task::ready(Ok(()));
        self._document_color_task = Task::ready(());
        self._semantic_tokens_task = Task::ready(());
        self._inlay_hint_task = Task::ready(());
    }
}

impl InputBaseState<EditorMode> {
    /// Apply a list of [`lsp_types::TextEdit`] to mutate the text.
    ///
    /// As in the protocol, every range is a place in the text before the first
    /// edit, and edits that insert at one place keep their order. Several edits
    /// are one undo step. Edits that overlap leave the text unchanged.
    pub fn apply_lsp_edits(
        &mut self,
        text_edits: &Vec<lsp_types::TextEdit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let [edit] = text_edits.as_slice() {
            let start = self.text.position_to_offset(&edit.range.start);
            let end = self.text.position_to_offset(&edit.range.end);

            let range_utf16 = self.range_to_utf16(&(start..end));
            self.replace_text_in_range_silent(Some(range_utf16), &edit.new_text, window, cx);
            return;
        }
        if !self.is_editable() {
            return;
        }

        let mut edits: Vec<(Range<usize>, String)> = text_edits
            .iter()
            .map(|edit| {
                let start = self.text.position_to_offset(&edit.range.start);
                let end = self.text.position_to_offset(&edit.range.end);
                let new_text = self.normalize_input(&edit.new_text).into_owned();
                (start..end.max(start), new_text)
            })
            .collect();
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        if edits.windows(2).any(|pair| pair[0].0.end > pair[1].0.start) {
            return;
        }

        let changes = |(range, text): &(Range<usize>, String)| {
            self.text.slice(range.clone()) != text.as_str()
        };
        edits.retain(changes);
        // Inserts at one place, and a replacement that starts there, are one
        // edit: their texts stay in order, and a cursor in the replaced text
        // ends up after all of them.
        edits.dedup_by(|(range, text), (into, into_text)| {
            let joins = into.start == range.start;
            if joins {
                into.end = range.end;
                into_text.push_str(text);
            }
            joins
        });
        edits.retain(changes);
        if edits.is_empty() {
            return;
        }

        if self.ime_marked_range.take().is_some() {
            self.undo_manager.commit_transaction();
        }
        self.replace_ranges_in_place(edits, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{EditorState, Redo, Undo};
    use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};
    use lsp_types::{Position, TextEdit};

    #[test]
    fn test_lsp_builder() {
        let highlighter: Rc<CompletionHighlighter> = Rc::new(highlight_contains);
        let mut lsp = Lsp::default().with_completion_highlighter(highlighter.clone());
        assert!(Rc::ptr_eq(lsp.completion_highlighter(), &highlighter));

        let replacement: Rc<CompletionHighlighter> = Rc::new(highlight_characters);
        lsp.set_completion_highlighter(replacement.clone());
        assert!(Rc::ptr_eq(lsp.completion_highlighter(), &replacement));
    }

    #[gpui::test]
    fn lsp_edits_are_places_in_the_text_before_the_first_one(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            editor = Some(cx.new(|cx| EditorState::new(window, cx)));
            gpui::EmptyView
        });
        let editor = editor.unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);

        let edit = |start: (u32, u32), end: (u32, u32), text: &str| {
            let start = Position::new(start.0, start.1);
            let end = Position::new(end.0, end.1);
            TextEdit::new(lsp_types::Range::new(start, end), text.into())
        };
        let parens = vec![edit((0, 0), (0, 0), "("), edit((0, 3), (0, 3), ")")];
        let cases = [
            ("foo bar", parens.clone(), "(foo) bar"),
            ("foo bar", parens.into_iter().rev().collect(), "(foo) bar"),
            // An edit that adds a line does not move the ones below it.
            (
                "use b;\nlet x = y;",
                vec![edit((0, 0), (0, 0), "use a;\n"), edit((1, 8), (1, 9), "z")],
                "use a;\nuse b;\nlet x = z;",
            ),
            // Edits at one place keep their order.
            (
                "x y",
                vec![
                    edit((0, 2), (0, 2), "a"),
                    edit((0, 2), (0, 2), "b"),
                    edit((0, 2), (0, 3), "c"),
                ],
                "x abc",
            ),
            (
                "foo bar",
                vec![edit((0, 0), (0, 3), "a"), edit((0, 2), (0, 5), "b")],
                "foo bar",
            ),
        ];
        for (text, edits, expected) in cases {
            editor.update_in(cx, |editor, window, cx| {
                editor.set_value(text, window, cx);
                let cursor = text.len() - 1;
                editor.set_selected_range(cursor..cursor, cx);
                editor.apply_lsp_edits(&edits, window, cx);
                assert_eq!(editor.value(), expected, "{edits:?}");
                assert!(editor.selections.is_single());

                if text != expected {
                    editor.undo(&Undo, window, cx);
                    assert_eq!(editor.value(), text, "one undo for {edits:?}");
                    assert_eq!(editor.selected_range(), cursor..cursor);
                }
            });
        }

        editor.update_in(cx, |editor, window, cx| {
            editor.set_value("foo bar", window, cx);
            editor.set_selected_range(5..5, cx);
            let edits = [edit((0, 0), (0, 0), "("), edit((0, 3), (0, 3), ")")];
            editor.apply_lsp_edits(&edits.to_vec(), window, cx);
            assert_eq!(editor.selected_range(), 7..7);

            // A cursor in replaced text goes after all that took its place.
            for cursor in [2, 3] {
                editor.set_value("foo bar", window, cx);
                editor.set_selected_range(cursor..cursor, cx);
                let edits = vec![edit((0, 0), (0, 0), "quux"), edit((0, 0), (0, 3), "")];
                editor.apply_lsp_edits(&edits, window, cx);
                assert_eq!(editor.value(), "quux bar");
                assert_eq!(editor.selected_range(), 4..4, "from {cursor}");
            }

            // Edits that change nothing leave the step before them alone.
            for edits in [
                vec![edit((0, 1), (0, 4), "foo"), edit((0, 5), (0, 8), "bar")],
                vec![edit((0, 1), (0, 1), "foo"), edit((0, 1), (0, 4), "")],
            ] {
                editor.set_value("foo bar", window, cx);
                editor.set_selected_range(0..0, cx);
                editor.replace_ranges([(0..0, "(")], window, cx);
                assert_eq!(editor.selected_range(), 1..1);
                editor.set_selected_range(6..6, cx);
                editor.apply_lsp_edits(&edits, window, cx);
                assert_eq!(editor.value(), "(foo bar");
                assert_eq!(editor.selected_range(), 6..6);
                editor.undo(&Undo, window, cx);
                assert_eq!(editor.value(), "foo bar");
                editor.redo(&Redo, window, cx);
                assert_eq!(editor.selected_range(), 1..1, "{edits:?}");
            }

            editor.set_value("(foo) bar", window, cx);
            editor.set_disabled(true, cx);
            editor.apply_lsp_edits(&edits.to_vec(), window, cx);
            assert_eq!(editor.value(), "(foo) bar");
        });
    }
}
