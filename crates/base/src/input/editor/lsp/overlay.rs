use super::*;
use crate::input::EditorMode;
use std::ops::Range;

use lsp_types::{CompletionItem, Hover, InsertTextFormat, InsertTextMode};

#[derive(Clone, Debug, Default)]
pub struct CompletionMenuState {
    pub open: bool,
    pub trigger_start_offset: Option<usize>,
    pub query: String,
    pub items: Vec<CompletionItem>,
    revision: u64,
}

impl CompletionMenuState {
    /// Bumped whenever the content changes.
    ///
    /// A renderer that mirrors this menu compares revisions to decide whether
    /// to rebuild, so it never has to compare the item list itself.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

#[derive(Clone, Debug, Default)]
pub struct CodeActionMenuState {
    pub open: bool,
    pub items: Vec<CodeActionItem>,
    revision: u64,
}

impl CodeActionMenuState {
    /// Bumped whenever the content changes. See [`CompletionMenuState::revision`].
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

#[derive(Clone, Debug)]
pub struct HoverPopoverState {
    pub symbol_range: Range<usize>,
    pub hover: Hover,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ContextMenuContent {
    pub(crate) completion: CompletionMenuState,
    pub(crate) code_action: CodeActionMenuState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputOverlayKind {
    Completion,
    CodeAction,
}

impl InputBaseState<EditorMode> {
    pub fn present_completion_items(
        &mut self,
        trigger_start_offset: usize,
        query: impl Into<String>,
        items: Vec<CompletionItem>,
        cx: &mut Context<Self>,
    ) {
        self.extras
            .context_menu_content
            .completion
            .trigger_start_offset = Some(trigger_start_offset);
        self.extras.context_menu_content.completion.query = query.into();
        self.extras.context_menu_content.completion.items = items;
        self.extras.context_menu_content.completion.open =
            !self.extras.context_menu_content.completion.items.is_empty();
        self.extras.context_menu_content.completion.bump();
        cx.notify();
    }

    pub fn present_code_actions(&mut self, items: Vec<CodeActionItem>, cx: &mut Context<Self>) {
        self.extras.context_menu_content.code_action.items = items;
        self.extras.context_menu_content.code_action.open = !self
            .extras
            .context_menu_content
            .code_action
            .items
            .is_empty();
        self.extras.context_menu_content.code_action.bump();
        cx.notify();
    }

    pub fn present_hover(
        &mut self,
        symbol_range: Range<usize>,
        hover: Hover,
        cx: &mut Context<Self>,
    ) {
        self.extras.hover_popover = Some(HoverPopoverState {
            symbol_range,
            hover,
        });
        cx.notify();
    }

    pub fn present_diagnostic(
        &mut self,
        diagnostic: crate::input::DiagnosticEntry,
        cx: &mut Context<Self>,
    ) {
        self.diagnostic_popover = Some(Rc::new(diagnostic));
        cx.notify();
    }

    pub fn clear_diagnostic_popover(&mut self, cx: &mut Context<Self>) {
        if self.diagnostic_popover.take().is_some() {
            cx.notify();
        }
    }

    pub fn route_overlay_action(
        &mut self,
        action: Box<dyn gpui::Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.handle_action_for_context_menu(action, window, cx)
    }

    pub fn set_overlay_action_handler(
        &mut self,
        handler: impl Fn(
            InputOverlayKind,
            Box<dyn gpui::Action>,
            &mut Window,
            &mut Context<InputBaseState<EditorMode>>,
        ) -> bool
        + 'static,
    ) {
        self.overlay_action_handler = Some(Rc::new(handler));
    }

    pub fn has_overlay_action_handler(&self) -> bool {
        self.overlay_action_handler.is_some()
    }

    pub fn dismiss_completion_overlay(&mut self, cx: &mut Context<Self>) {
        if self.extras.context_menu_content.completion.open {
            self.extras.context_menu_content.completion.open = false;
            cx.notify();
        }
    }

    pub fn dismiss_code_action_overlay(&mut self, cx: &mut Context<Self>) {
        if self.extras.context_menu_content.code_action.open {
            self.extras.context_menu_content.code_action.open = false;
            cx.notify();
        }
    }

    pub fn insert_completion(
        &mut self,
        item: &CompletionItem,
        fallback_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut range = fallback_range;
        let mut new_text = item.label.clone();
        if let Some(edit) = item.text_edit.as_ref() {
            match edit {
                lsp_types::CompletionTextEdit::Edit(edit) => {
                    new_text.clone_from(&edit.new_text);
                    range = self.text.position_to_offset(&edit.range.start)
                        ..self.text.position_to_offset(&edit.range.end);
                }
                lsp_types::CompletionTextEdit::InsertAndReplace(edit) => {
                    new_text.clone_from(&edit.new_text);
                    range = self.text.position_to_offset(&edit.replace.start)
                        ..self.text.position_to_offset(&edit.replace.end);
                }
            }
        } else if let Some(insert_text) = item.insert_text.as_ref() {
            new_text.clone_from(insert_text);
            range = range.end..range.end;
        }
        // The format applies to the text the item gives, not to its label.
        let is_snippet = item.insert_text_format == Some(InsertTextFormat::SNIPPET)
            && (item.text_edit.is_some() || item.insert_text.is_some());
        let additional = self.additional_completion_edits(item, &range);
        self.completion_inserting = true;
        if is_snippet {
            let as_is = item.insert_text_mode == Some(InsertTextMode::AS_IS);
            self.insert_snippet(&new_text, range, as_is, additional, window, cx);
        } else if additional.is_empty() {
            let range = self.range_to_utf16(&range);
            self.replace_text_in_range_silent(Some(range), &new_text, window, cx);
        } else {
            self.replace_completion(range, new_text, additional, window, cx);
        }
        self.completion_inserting = false;
        self.focus(window, cx);
    }

    /// [`CompletionItem::additional_text_edits`] in byte offsets.
    ///
    /// The protocol forbids them to overlap `main` or each other. An item that
    /// breaks the rule only inserts its text.
    fn additional_completion_edits(
        &self,
        item: &CompletionItem,
        main: &Range<usize>,
    ) -> Vec<(Range<usize>, String)> {
        let edits: Vec<_> = item
            .additional_text_edits
            .iter()
            .flatten()
            .map(|edit| {
                let start = self.text.position_to_offset(&edit.range.start);
                let end = self.text.position_to_offset(&edit.range.end);
                (start..end.max(start), edit.new_text.clone())
            })
            .collect();
        let mut ranges: Vec<_> = edits.iter().map(|(range, _)| range).chain([main]).collect();
        ranges.sort_by_key(|range| (range.start, range.end));
        if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
            return Vec::new();
        }
        edits
    }

    #[doc(hidden)]
    pub fn completion_menu_state(&self) -> &CompletionMenuState {
        &self.extras.context_menu_content.completion
    }

    #[doc(hidden)]
    pub fn code_action_menu_state(&self) -> &CodeActionMenuState {
        &self.extras.context_menu_content.code_action
    }

    pub fn hover_popover(&self) -> Option<&HoverPopoverState> {
        self.extras.hover_popover.as_ref()
    }

    pub fn dismiss_lsp_overlays(&mut self, cx: &mut Context<Self>) {
        self.hide_context_menu(cx);
        self.clear_hover_state(cx);
        self.dismiss_signature_help(cx);
        self.close_rename(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{EditorState, Undo};
    use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};
    use lsp_types::{CompletionTextEdit, Position, TextEdit};

    fn edit(start: (u32, u32), end: (u32, u32), text: &str) -> TextEdit {
        TextEdit::new(
            lsp_types::Range::new(Position::new(start.0, start.1), Position::new(end.0, end.1)),
            text.into(),
        )
    }

    fn accept(
        cx: &mut TestAppContext,
        text: &str,
        cursor: usize,
        main: TextEdit,
        additional: Vec<TextEdit>,
        check: impl FnOnce(&mut EditorState, &mut Window, &mut Context<EditorState>),
    ) {
        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(400.), px(100.)), |window, cx| {
            editor = Some(cx.new(|cx| EditorState::new(window, cx).default_value(text)));
            gpui::EmptyView
        });
        let editor = editor.unwrap();
        let item = CompletionItem {
            label: "Invoice".into(),
            text_edit: Some(CompletionTextEdit::Edit(main)),
            additional_text_edits: Some(additional),
            ..Default::default()
        };
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.set_selected_range(cursor..cursor, cx);
            editor.insert_completion(&item, cursor..cursor, window, cx);
            check(editor, window, cx);
        });
    }

    #[gpui::test]
    fn completion_applies_additional_edits_as_one_undo_step(cx: &mut TestAppContext) {
        let text = "<?php\n\nuse A\\Z;\n\nnew Invo;\n";
        let cursor = text.find("Invo").unwrap() + 4;
        accept(
            cx,
            text,
            cursor,
            edit((4, 4), (4, 8), "Invoice"),
            vec![edit((2, 0), (2, 0), "use A\\Invoice;\n")],
            |editor, window, cx| {
                let accepted = "<?php\n\nuse A\\Invoice;\nuse A\\Z;\n\nnew Invoice;\n";
                assert_eq!(editor.value(), accepted);
                let end = accepted.rfind("Invoice").unwrap() + "Invoice".len();
                assert_eq!(editor.selected_range(), end..end);
                assert!(editor.selections.is_single());

                editor.undo(&Undo, window, cx);
                assert_eq!(editor.value(), text);
                assert_eq!(editor.selected_range(), cursor..cursor);
                assert!(editor.selections.is_single());
            },
        );
    }

    #[gpui::test]
    fn additional_edits_keep_their_order_around_the_completed_word(cx: &mut TestAppContext) {
        accept(
            cx,
            "ç Invo z",
            7,
            edit((0, 2), (0, 6), "Invoice"),
            vec![
                edit((0, 2), (0, 2), "a"),
                edit((0, 2), (0, 2), "b"),
                edit((0, 7), (0, 8), "end"),
            ],
            |editor, _, _| {
                assert_eq!(editor.value(), "ç abInvoice end");
                assert_eq!(editor.cursor(), "ç abInvoice".len());
            },
        );
    }

    #[gpui::test]
    fn additional_edits_over_the_completed_word_are_ignored(cx: &mut TestAppContext) {
        accept(
            cx,
            "new Invo;",
            8,
            edit((0, 4), (0, 8), "Invoice"),
            vec![
                edit((0, 0), (0, 5), "broken"),
                edit((0, 9), (0, 9), " // ok"),
            ],
            |editor, _, _| {
                assert_eq!(editor.value(), "new Invoice;");
                assert_eq!(editor.cursor(), "new Invoice".len());
            },
        );
    }
}
