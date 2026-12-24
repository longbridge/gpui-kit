use std::{ops::Range, rc::Rc};

use anyhow::Result;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, Focusable as _, SharedString,
    Subscription, Task, Window,
};
use lsp_types::{Position, PrepareRenameResponse, TextEdit};
use ropey::Rope;
use sum_tree::Bias;

use crate::input::{EditorMode, InputBaseState, InputEvent, InputState, Rename, RopeExt};

/// Finds the symbol at the caret and the edits that give it a new name.
///
/// <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_rename>
///
/// Positions count characters, as in the other providers and in
/// [`RopeExt::offset_to_position`]; one past the end of a line or of the text
/// is that end. The editor is being updated when it calls a provider: read or
/// update it only from the returned task.
pub trait RenameProvider {
    /// Computes the edits of this editor's text that give the symbol starting
    /// at the byte `offset` the name `new_name`, as it was typed.
    ///
    /// textDocument/rename
    ///
    /// <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_rename>
    ///
    /// A language server answers with a `WorkspaceEdit`. Check its URI, its
    /// version and the confirmations it asks for, and return the edits of this
    /// document. If the rename changes other files, apply those edits yourself
    /// from the returned task, or return an error if you do not support them.
    ///
    /// Change the other files as the last step before the task returns, after
    /// everything that can fail or wait. The task is dropped when the text or the
    /// typed name changes and when the field closes, so one that awaits between
    /// files can stop halfway. The two parts are not atomic: if the text or the
    /// name changes or the field closes right then, or the returned edits are
    /// refused, the other files have changed and this document has not. Undo in
    /// this editor restores only this document.
    ///
    /// The caret ends after the new name, or after the whole replacement when
    /// an edit rewrites more than the name.
    ///
    /// Edits that overlap, or none of which touches the symbol, are refused as
    /// a whole. A refusal or an error is shown under the field, which stays
    /// open to correct the name. When `set_value` or an IME that is still
    /// composing changes the name, the task goes on and its answer is discarded.
    fn rename(
        &self,
        text: &Rope,
        offset: usize,
        new_name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<TextEdit>>>;

    /// Finds the symbol to rename at the byte `offset`, before the field opens.
    ///
    /// textDocument/prepareRename
    ///
    /// <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_prepareRename>
    ///
    /// The editor says so instead of opening the field when the answer is
    /// `None`, an error, or a range that is empty or does not touch `offset`.
    /// The default answers with the protocol's default behavior, which is the
    /// word at `offset`.
    fn prepare_rename(
        &self,
        _text: &Rope,
        _offset: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Option<PrepareRenameResponse>>> {
        Task::ready(Ok(Some(PrepareRenameResponse::DefaultBehavior {
            default_behavior: true,
        })))
    }
}

/// Why nothing was renamed, for the application to word.
#[doc(hidden)]
pub enum RenameError {
    /// There is no symbol to rename at the caret.
    Refused,
    /// The edits overlap, or none of them touches the symbol.
    Unchanged,
    /// The message of the provider.
    Provider(SharedString),
}

/// A rename in progress, from the provider's answer about the symbol until
/// the new name is applied or given up.
#[doc(hidden)]
pub struct RenameSession {
    /// The provider that found the symbol, the only one to ask about it.
    provider: Rc<dyn RenameProvider>,
    symbol_range: Range<usize>,
    /// The name the field opened with.
    name: SharedString,
    input: Option<Entity<InputState>>,
    error: Option<RenameError>,
    document_revision: u64,
    /// The window with the field. Another window that draws the editor may be
    /// the editor's current one, and some paths that end the session have none.
    window: AnyWindowHandle,
    _subscription: Option<Subscription>,
}

impl RenameSession {
    /// The bytes of the symbol, or an empty range at the caret when it was
    /// refused.
    pub fn symbol_range(&self) -> Range<usize> {
        self.symbol_range.clone()
    }

    /// The field with the new name, which the application's input element
    /// draws; `None` when the symbol was refused.
    pub fn input(&self) -> Option<&Entity<InputState>> {
        self.input.as_ref()
    }

    /// Why nothing was renamed.
    pub fn error(&self) -> Option<&RenameError> {
        self.error.as_ref()
    }
}

impl InputBaseState<EditorMode> {
    pub(crate) fn on_action_rename(
        &mut self,
        _: &Rename,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rename(window, cx);
    }

    /// Ask the [`RenameProvider`] about the symbol at the caret and open a
    /// field there to type its new name. Focuses the editor.
    ///
    /// There is no default keybinding; applications can dispatch [`Rename`] in
    /// the `Input && mode == editor` context or call this method from a
    /// command.
    ///
    /// Enter applies the provider's edits in one undo step, and an empty or
    /// unchanged name only closes the field, as Escape, moving the focus away
    /// and scrolling or folding the caret out of view do. A late answer is
    /// dropped once the field closed, or the text, the name or the provider
    /// changed. Disabled and readonly editors, editors without a provider and
    /// IME preedit issue no request. Neither does an editor without
    /// [`Self::set_overlay_action_handler`], as the unstyled
    /// [`Editor`](crate::input::Editor) by itself.
    pub fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Whatever draws the overlays has installed this handler. A field that
        // nobody draws would take the focus unseen.
        if !self.is_editable()
            || self.ime_marked_range.is_some()
            || !self.has_overlay_action_handler()
        {
            return;
        }
        let Some(provider) = self.extras.lsp.rename_provider.clone() else {
            return;
        };

        self.dismiss_lsp_overlays(cx);
        self.focus(window, cx);
        let offset = self.cursor();
        let revision = self.document_revision;
        let task = provider.prepare_rename(&self.text, offset, window, cx);
        self.extras.lsp._rename_task = cx.spawn_in(window, async move |editor, cx| {
            let symbol = task.await;
            crate::input::update_in_task_window(&editor, cx, |editor, window, cx| {
                if editor.is_editable()
                    && editor.focus_handle.is_focused(window)
                    && editor.document_revision == revision
                    && editor.cursor() == offset
                    && editor.is_rename_provider(&provider)
                {
                    editor.open_rename(provider, offset, symbol, window, cx);
                }
            })
        });
    }

    fn is_rename_provider(&self, provider: &Rc<dyn RenameProvider>) -> bool {
        (self.extras.lsp.rename_provider.as_ref())
            .is_some_and(|current| Rc::ptr_eq(current, provider))
    }

    fn open_rename(
        &mut self,
        provider: Rc<dyn RenameProvider>,
        offset: usize,
        symbol: Result<Option<PrepareRenameResponse>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let symbol = symbol.map(|answer| self.prepared_symbol(offset, answer?));
        let mut session = RenameSession {
            provider,
            symbol_range: offset..offset,
            name: SharedString::default(),
            input: None,
            error: None,
            document_revision: self.document_revision,
            window: window.window_handle(),
            _subscription: None,
        };
        match symbol {
            Ok(Some((range, name))) => {
                let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
                // A field of one line leaves out line breaks and tabs.
                session.name = input.read(cx).value();
                input.update(cx, |input, cx| {
                    input.select_all(window, cx);
                    input.focus(window, cx);
                });
                let editor = cx.entity().downgrade();
                session._subscription =
                    Some(
                        window.subscribe(&input, cx, move |_, event: &InputEvent, window, cx| {
                            _ = editor.update(cx, |editor, cx| {
                                editor.on_rename_input_event(event, window, cx);
                            });
                        }),
                    );
                session.symbol_range = range;
                session.input = Some(input);
            }
            Ok(None) => session.error = Some(RenameError::Refused),
            Err(error) => session.error = Some(RenameError::Provider(error.to_string().into())),
        }
        self.extras.rename = Some(session);
        // The field is drawn beside the caret. The next layout brings it into
        // view sideways, and after a fold also down: only that one has laid out
        // a line that was out of view, and knows how far the text scrolls.
        if !self.unfold_at(self.text.offset_to_position(offset), cx) {
            self.scroll_to(offset, None, cx);
        }
        self.last_selected_range = None;
        self.deferred_scroll_offset = None;
        cx.notify();
    }

    /// The symbol in the answer about `offset`, and the name to start from.
    /// `None` unless `offset` is in the symbol or right after it.
    fn prepared_symbol(
        &self,
        offset: usize,
        answer: PrepareRenameResponse,
    ) -> Option<(Range<usize>, String)> {
        let (range, placeholder) = match answer {
            PrepareRenameResponse::Range(range) => (self.rename_range(range)?, None),
            PrepareRenameResponse::RangeWithPlaceholder { range, placeholder } => {
                (self.rename_range(range)?, Some(placeholder))
            }
            PrepareRenameResponse::DefaultBehavior { default_behavior } => {
                let word = word_touching(&self.text, offset).filter(|_| default_behavior);
                (word?, None)
            }
        };
        if range.is_empty() || !(range.start..=range.end).contains(&offset) {
            return None;
        }
        let name = placeholder.unwrap_or_else(|| self.text.slice(range.clone()).to_string());
        Some((range, name))
    }

    fn on_rename_input_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // An answer, or an error, is about the name before this change.
            InputEvent::Change => {
                self.extras.lsp._rename_task = Task::ready(Ok(()));
                self.set_rename_error(None, window, cx);
            }
            InputEvent::PressEnter { .. } => self.confirm_rename(window, cx),
            // Activating another window is reported as a blur too, but the
            // field has the focus again when this window comes back.
            InputEvent::Blur if window.is_window_active() => self.close_rename(cx),
            InputEvent::Blur | InputEvent::Focus => {}
        }
    }

    fn confirm_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.extras.rename.as_ref() else {
            return;
        };
        let Some(input) = session.input.clone() else {
            return;
        };
        let field = input.read(cx);
        if field.loading || field.is_composing() {
            return;
        }
        let new_name = field.value();
        let field_revision = field.document_revision;
        let provider = session.provider.clone();
        if new_name.trim().is_empty()
            || session.name == new_name
            || !self.is_rename_provider(&provider)
        {
            self.close_rename(cx);
            return;
        }

        let offset = session.symbol_range.start;
        let task = provider.rename(&self.text, offset, &new_name, window, cx);
        input.update(cx, |input, cx| input.set_loading(true, window, cx));
        self.extras.lsp._rename_task = cx.spawn_in(window, async move |editor, cx| {
            let edits = task.await;
            crate::input::update_in_task_window(&editor, cx, |editor, window, cx| {
                // The focus can leave the field without a blur while the window
                // is inactive.
                if !input.focus_handle(cx).is_focused(window)
                    || !editor.is_rename_provider(&provider)
                {
                    editor.close_rename(cx);
                } else if input.read(cx).document_revision != field_revision {
                    // Composed text and `set_value` change the name without
                    // an `InputEvent::Change`.
                    editor.set_rename_error(None, window, cx);
                } else {
                    editor.apply_rename(edits, window, cx);
                }
            })
        });
    }

    fn apply_rename(
        &mut self,
        edits: Result<Vec<TextEdit>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(symbol) = (self.extras.rename.as_ref())
            .filter(|rename| rename.document_revision == self.document_revision)
            .map(|rename| rename.symbol_range.clone())
            // Moved by code, the caret may be elsewhere before a frame shows it.
            .filter(|symbol| (symbol.start..=symbol.end).contains(&self.cursor()))
        else {
            self.close_rename(cx);
            return;
        };
        let edits = edits
            .map_err(|error| RenameError::Provider(error.to_string().into()))
            .and_then(|edits| {
                self.rename_edits(edits, &symbol)
                    .ok_or(RenameError::Unchanged)
            });
        let edits = match edits {
            Ok(edits) => edits,
            Err(error) => {
                self.set_rename_error(Some(error), window, cx);
                return;
            }
        };

        let caret = caret_after(&symbol, &edits);
        // The group keeps all the cursors from before for undo, and for redo
        // the one caret left instead of one per edit.
        self.begin_undo_group();
        // Closes the field too, as any change of the text does.
        self.replace_ranges(edits, window, cx);
        self.selections.remove_all_but_active();
        self.set_cursor_to(self.cursor_boundary(caret, Bias::Left));
        // Down looks for the column then: the layout is still the old text's.
        self.active_selection_mut().column_anchor = None;
        self.end_undo_group();
    }

    /// The bytes and the new text of `edits`, in order and without those that
    /// change nothing. `None` when two of them overlap, one ends before it
    /// starts, or none touches `symbol`.
    fn rename_edits(
        &self,
        edits: Vec<TextEdit>,
        symbol: &Range<usize>,
    ) -> Option<Vec<(Range<usize>, String)>> {
        let edits = (edits.into_iter())
            .map(|edit| Some((self.rename_range(edit.range)?, edit.new_text)))
            .collect::<Option<Vec<_>>>();
        let Some(mut edits) = edits else {
            tracing::warn!("refused a rename: an edit of the provider ends before it starts");
            return None;
        };
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        if (edits.windows(2)).any(|pair| pair[0].0.end > pair[1].0.start) {
            tracing::warn!("refused a rename: two edits of the provider overlap");
            return None;
        }

        edits.retain(|(range, text)| self.text.slice(range.clone()) != text.as_str());
        let touches_symbol = edits.iter().any(|(range, _)| {
            if range.is_empty() {
                (symbol.start..=symbol.end).contains(&range.start)
            } else {
                range.start < symbol.end && symbol.start < range.end
            }
        });
        touches_symbol.then_some(edits)
    }

    /// The bytes of `range`, or `None` when it ends before it starts. A column
    /// past the end of a line is that end, before a CRLF.
    fn rename_range(&self, range: lsp_types::Range) -> Option<Range<usize>> {
        let offset = |position: &Position| {
            self.cursor_boundary(self.text.position_to_offset(position), Bias::Left)
        };
        (range.start <= range.end).then(|| offset(&range.start)..offset(&range.end))
    }

    /// Show `error` under the field, which stops waiting for the provider.
    fn set_rename_error(
        &mut self,
        error: Option<RenameError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.extras.rename.as_mut() else {
            return;
        };
        let Some(input) = session.input.clone() else {
            return;
        };
        // Most changes of the name have nothing to take back.
        if error.is_none() && session.error.is_none() && !input.read(cx).loading {
            return;
        }
        session.error = error;
        input.update(cx, |input, cx| input.set_loading(false, window, cx));
        cx.notify();
    }

    /// The rename in progress, for the application to draw.
    #[doc(hidden)]
    pub fn rename_session(&self) -> Option<&RenameSession> {
        self.extras.rename.as_ref()
    }

    /// Give up the rename in progress. If its field had the focus, the editor
    /// gets it, or nothing does when the editor is disabled.
    #[doc(hidden)]
    pub fn close_rename(&mut self, cx: &mut Context<Self>) {
        self.extras.lsp._rename_task = Task::ready(Ok(()));
        let Some(session) = self.extras.rename.take() else {
            return;
        };
        cx.notify();
        let Some(input) = session.input else {
            return;
        };
        let editor_focus = (!self.disabled).then(|| self.focus_handle.clone());
        cx.defer(move |cx| {
            _ = session.window.update(cx, |_, window, cx| {
                if input.focus_handle(cx).is_focused(window) {
                    match editor_focus {
                        Some(focus_handle) => focus_handle.focus(window, cx),
                        None => window.blur(cx),
                    }
                }
            });
        });
    }

    /// Give up a rename when the caret moves, the text changes or the editor
    /// loses the focus.
    ///
    /// An open field stays while the text is the same and can be edited,
    /// because opening it is what blurs the editor. A request about the symbol
    /// stays too: its answer is checked when it arrives.
    pub(crate) fn dismiss_rename(&mut self, cx: &mut Context<Self>) {
        let stays = (self.extras.rename.as_ref()).is_none_or(|rename| {
            self.is_editable()
                && rename.input.is_some()
                && rename.document_revision == self.document_revision
        });
        if !stays {
            self.close_rename(cx);
        }
    }

    /// Lets Escape close the message of a refused rename. Returns true when it
    /// was on screen, so the Escape is consumed.
    pub(crate) fn escape_rename(&mut self, cx: &mut Context<Self>) -> bool {
        let shown = self.extras.rename.is_some();
        self.close_rename(cx);
        shown
    }
}

/// The word `offset` is in or right after, also at the end of the text, where
/// [`RopeExt::word_range`] finds none.
fn word_touching(text: &Rope, offset: usize) -> Option<Range<usize>> {
    text.word_range(offset).or_else(|| {
        text.word_range(offset.checked_sub(1)?)
            .filter(|range| range.end == offset)
    })
}

/// Where `symbol` ends after `edits`, which are in order: after the new text
/// when one reaches past the symbol or adds to its end.
fn caret_after(symbol: &Range<usize>, edits: &[(Range<usize>, String)]) -> usize {
    let (mut end, mut added, mut removed) = (symbol.end, 0, 0);
    for (range, text) in edits {
        if range.start < symbol.end || *range == (symbol.end..symbol.end) {
            end = end.max(range.end);
            added += text.len();
            removed += range.len();
        }
    }
    end + added - removed
}

#[cfg(test)]
mod tests {
    use gpui::{EntityInputHandler as _, TestAppContext, VisualTestContext};

    use super::*;
    use crate::input::EditorState;

    struct Names;

    impl RenameProvider for Names {
        fn rename(
            &self,
            _: &Rope,
            _: usize,
            _: &str,
            _: &mut Window,
            _: &mut App,
        ) -> Task<Result<Vec<TextEdit>>> {
            Task::ready(Ok(Vec::new()))
        }
    }

    fn editor<'a>(
        text: &'static str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<EditorState>, &'a mut VisualTestContext) {
        cx.update(crate::init);
        cx.add_window_view(|window, cx| {
            let mut editor = EditorState::new(window, cx).default_value(text);
            editor.lsp_mut().rename_provider = Some(Rc::new(Names));
            editor
        })
    }

    fn range(start: u32, end: u32) -> lsp_types::Range {
        lsp_types::Range::new(Position::new(0, start), Position::new(0, end))
    }

    #[gpui::test]
    fn a_field_opens_only_where_it_can_be_drawn_and_used(cx: &mut TestAppContext) {
        let (editor, cx) = editor("foo bar", cx);
        let mut opens = |change: fn(&mut EditorState, &mut Window, &mut Context<EditorState>)| {
            let asked = cx.update(|window, cx| {
                window.blur(cx);
                editor.update(cx, |editor, cx| {
                    change(editor, window, cx);
                    editor.rename(window, cx);
                    // It takes the focus to ask the provider.
                    editor.focus_handle.is_focused(window)
                })
            });
            cx.run_until_parked();
            let opened = editor.read_with(cx, |editor, _| editor.rename_session().is_some());
            assert_eq!(asked, opened);
            opened
        };

        assert!(!opens(|_, _, _| {}), "nothing draws the overlays");
        assert!(!opens(|editor, _, cx| {
            editor.set_overlay_action_handler(|_, _, _, _| false);
            editor.set_disabled(true, cx);
        }));
        assert!(!opens(|editor, _, cx| {
            editor.set_disabled(false, cx);
            editor.set_readonly(true, cx);
        }));
        assert!(!opens(|editor, window, cx| {
            editor.set_readonly(false, cx);
            editor.replace_and_mark_text_in_range(None, "a", None, window, cx);
        }));
        assert!(!opens(|editor, window, cx| {
            editor.unmark_text(window, cx);
            editor.lsp_mut().rename_provider = None;
        }));
        assert!(opens(|editor, _, _| {
            editor.lsp_mut().rename_provider = Some(Rc::new(Names));
        }));
        // An answer is dropped once the caret left its symbol.
        assert!(opens(|editor, window, cx| {
            editor.set_selected_range(6..6, cx);
            let edit = TextEdit::new(range(0, 4), "baz".into());
            editor.apply_rename(Ok(vec![edit]), window, cx);
            assert!(editor.rename_session().is_none());
            assert_eq!(editor.value(), "afoo bar");
        }));

        // Disabling the editor takes the focus from the field, and gets none.
        let field = editor.read_with(cx, |editor, _| editor.rename_session()?.input().cloned());
        editor.update(cx, |editor, cx| editor.set_disabled(true, cx));
        cx.update(|window, cx| {
            assert!(!field.unwrap().focus_handle(cx).is_focused(window));
            assert!(!editor.focus_handle(cx).is_focused(window));
        });
    }

    #[gpui::test]
    fn the_symbol_to_rename_touches_the_caret(cx: &mut TestAppContext) {
        use PrepareRenameResponse::{DefaultBehavior, Range as Symbol, RangeWithPlaceholder};

        let word = |default_behavior| DefaultBehavior { default_behavior };
        let named = |range, name: &str| RangeWithPlaceholder {
            range,
            placeholder: name.into(),
        };
        let (editor, cx) = editor("größe;\r\n$end", cx);
        for (caret, answer, expected) in [
            (2, Symbol(range(0, 5)), Some((0..7, "größe"))),
            (7, Symbol(range(0, 5)), Some((0..7, "größe"))),
            (8, Symbol(range(0, 5)), None),
            (0, Symbol(range(5, 6)), None),
            (0, Symbol(range(0, 0)), None),
            (0, Symbol(range(5, 0)), None),
            // A column past the end of the line is before its CRLF.
            (8, Symbol(range(5, 100)), Some((7..8, ";"))),
            (0, named(range(0, 5), "size"), Some((0..7, "size"))),
            (14, word(true), Some((11..14, "end"))),
            (14, word(false), None),
        ] {
            let case = format!("{caret}, {answer:?}");
            let symbol = editor.read_with(cx, |editor, _| editor.prepared_symbol(caret, answer));
            let expected = expected.map(|(range, name)| (range, name.to_string()));
            assert_eq!(symbol, expected, "{case}");
        }
    }

    #[gpui::test]
    fn the_caret_ends_after_the_edits_that_touch_the_symbol(cx: &mut TestAppContext) {
        let (editor, cx) = editor("foo;!\r\n", cx);
        for (edits, expected) in [
            (vec![(0, 3, "size")], Some(("size;!\r\n", 4))),
            (vec![(3, 3, "bar")], Some(("foobar;!\r\n", 6))),
            (vec![(0, 0, "bar")], Some(("barfoo;!\r\n", 6))),
            (vec![(1, 2, "")], Some(("fo;!\r\n", 2))),
            // After all of a replacement that is more than the name.
            (vec![(0, 3, "bar: foo")], Some(("bar: foo;!\r\n", 8))),
            (vec![(0, 4, "bar,")], Some(("bar,!\r\n", 4))),
            (vec![(4, 100, "?"), (0, 3, "a")], Some(("a;?\r\n", 1))),
            (vec![], None),
            (vec![(0, 3, "foo")], None),
            (vec![(3, 4, ",")], None),
            (vec![(3, 0, "bar")], None),
            (vec![(0, 3, "bar"), (2, 4, "bar")], None),
            // It overlaps an edit that changes nothing.
            (vec![(0, 3, "foo"), (0, 1, "b")], None),
        ] {
            let case = format!("{edits:?}");
            let renamed = editor.read_with(cx, |editor, _| {
                let edits = (edits.into_iter())
                    .map(|(start, end, text)| TextEdit::new(range(start, end), text.into()))
                    .collect();
                let edits = editor.rename_edits(edits, &(0..3))?;
                let mut text = editor.text.clone();
                for (range, new_text) in edits.iter().rev() {
                    text.replace(range.clone(), new_text);
                }
                Some((text.to_string(), caret_after(&(0..3), &edits)))
            });
            let expected = expected.map(|(text, caret)| (text.to_string(), caret));
            assert_eq!(renamed, expected, "{case}");
        }
    }
}
