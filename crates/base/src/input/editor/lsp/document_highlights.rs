use std::{ops::Range, rc::Rc, time::Duration};

use anyhow::Result;
use gpui::{App, Context, Hsla, Task, Window};
use lsp_types::{DocumentHighlight, DocumentHighlightKind};
use ropey::Rope;

use crate::input::{EditorMode, InputBaseState, Lsp, RopeExt, rope_ext::is_word_char};

/// The bytes read of a selection, and the characters beside a caret, to find a
/// name. This runs on each change of the selection, and a word can be as long
/// as the document.
const MAX_NAME_LEN: usize = 1024;

/// A provider of document highlights: the places in the document that use the
/// name at the caret.
///
/// This is the editor counterpart of the LSP `textDocument/documentHighlight`
/// request. The editor asks when the caret has rested for a moment on or beside
/// a word, or a selection inside one word has, and fills the background of the
/// ranges of the answer while it has focus in the active window. A range of kind
/// [`WRITE`](DocumentHighlightKind::WRITE) gets a stronger fill.
///
/// Moving the caret to another highlighted range keeps them all. Moving it
/// elsewhere, or editing the text, removes them, and the editor asks again when
/// the caret is at a word. A late answer for the old caret or text is dropped.
pub trait DocumentHighlightProvider {
    /// Fetches the ranges to highlight for the name at the byte `offset`.
    ///
    /// The offset is the caret, or the start of a selection inside the name. A
    /// caret can be right after the name, also at the end of `text`. The columns
    /// of the ranges count characters, as those of
    /// [`RopeExt::offset_to_position`] do; convert the ones of a language server
    /// that counts UTF-16 code units. The ranges should not overlap: of two that
    /// do, the one that starts later loses the part they share. An empty answer,
    /// such as for the `null` of a language server, highlights nothing, and so does
    /// an error.
    ///
    /// textDocument/documentHighlight
    ///
    /// <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_documentHighlight>
    fn document_highlights(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<DocumentHighlight>>>;
}

/// The ranges of the provider's last answer, and what it was asked about.
#[derive(Default)]
pub(crate) struct DocumentHighlights {
    /// Sorted, without overlaps, and whether the name is written there.
    ranges: Vec<(Range<usize>, bool)>,
    /// The document revision and selection that `ranges`, or the request in
    /// flight, belong to.
    asked: Option<(u64, Range<usize>)>,
}

impl DocumentHighlights {
    /// Whether `selection` lies inside one of the ranges.
    fn contains(&self, selection: &Range<usize>) -> bool {
        let next = self
            .ranges
            .partition_point(|(range, _)| range.start <= selection.start);
        next > 0 && selection.end <= self.ranges[next - 1].0.end
    }
}

/// Whether `selection` is a caret on or beside a word, or lies inside a word.
fn is_at_word(text: &Rope, selection: &Range<usize>) -> bool {
    if selection.is_empty() {
        let before = text.chars_at(selection.start).reversed();
        let after = text.chars_at(selection.start);
        return starts_with_word(before) || starts_with_word(after);
    }
    selection.len() <= MAX_NAME_LEN && text.slice(selection.clone()).chars().all(is_word_char)
}

/// Whether `chars` start with a word. Combining marks alone are none: an emoji
/// such as `❤️` ends in one.
fn starts_with_word(chars: impl Iterator<Item = char>) -> bool {
    chars
        .take(MAX_NAME_LEN)
        .take_while(|c| is_word_char(*c))
        .any(|c| c.is_alphanumeric() || c == '_')
}

fn ranges_from_response(
    text: &Rope,
    highlights: Vec<DocumentHighlight>,
) -> Vec<(Range<usize>, bool)> {
    let mut ranges: Vec<_> = highlights
        .into_iter()
        .map(|highlight| {
            let start = text.position_to_offset(&highlight.range.start);
            let end = text.position_to_offset(&highlight.range.end);
            let is_write = highlight.kind == Some(DocumentHighlightKind::WRITE);
            (start..end, is_write)
        })
        .collect();
    // Of two equal ranges, such as the read and the write of `x += 1`, the
    // write comes first and is the one that stays.
    ranges.sort_by_key(|(range, is_write)| (range.start, !is_write));
    let mut end = 0;
    ranges.retain_mut(|(range, _)| {
        range.start = range.start.max(end);
        if range.start >= range.end {
            return false;
        }
        end = range.end;
        true
    });
    ranges
}

impl Lsp {
    pub(crate) fn clear_document_highlights(&mut self) {
        self.document_highlights = DocumentHighlights::default();
        self._document_highlight_task = Task::ready(());
    }
}

impl InputBaseState<EditorMode> {
    /// Drop the highlights that no longer belong to the text and caret, and ask
    /// the provider about the word the caret is at now.
    ///
    /// Called before every layout: edits, caret moves and focus changes take
    /// many paths, most of them without a window, and all of them end in one.
    /// It does nothing in a frame that none of them caused.
    pub(crate) fn sync_document_highlights(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.extras.lsp.document_highlight_provider.clone() else {
            self.extras.lsp.clear_document_highlights();
            return;
        };
        let selection = self.selected_range();
        let asked = Some((self.document_revision, selection.clone()));
        let highlights = &self.extras.lsp.document_highlights;
        if highlights.asked == asked {
            return;
        }
        // The preedit is not text yet; committing it is an edit that asks again.
        if !self.shows_document_highlights(window, cx) || self.ime_marked_range.is_some() {
            // An answer stays for when the focus returns, but a request that is
            // still on its way was for the old caret.
            if highlights.ranges.is_empty() {
                self.extras.lsp.clear_document_highlights();
            }
            return;
        }

        let highlights = &mut self.extras.lsp.document_highlights;
        let is_same_text = highlights
            .asked
            .as_ref()
            .is_some_and(|(revision, _)| *revision == self.document_revision);
        let is_at_word = is_at_word(&self.text, &selection);
        // A marked name can have a place beside no word, such as inside `a::b`.
        let can_stay = is_at_word || selection.is_empty();
        if can_stay && is_same_text && highlights.contains(&selection) {
            highlights.asked = asked;
            return;
        }

        self.extras.lsp.clear_document_highlights();
        self.extras.lsp.document_highlights.asked = asked.clone();
        if !is_at_word {
            return;
        }

        let text = self.text.clone();
        // debounce timer 100ms
        self.extras.lsp._document_highlight_task = cx.spawn_in(window, async move |editor, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;

            let request = cx.update(|window, cx| {
                // The editor can have changed since its last layout.
                let is_current = editor.read_with(cx, |editor, cx| {
                    editor.shows_document_highlights(window, cx)
                        && editor.is_highlight_request_current(&asked, &provider)
                });
                matches!(is_current, Ok(true))
                    .then(|| provider.document_highlights(&text, selection.start, window, cx))
            });
            let ranges = match request {
                // A failed request counts as an answer without highlights.
                Ok(Some(request)) => {
                    let response = request.await.unwrap_or_default();
                    // A name can have many thousands of uses in a long text.
                    let ranges = cx
                        .background_executor()
                        .spawn(async move { ranges_from_response(&text, response) });
                    Some(ranges.await)
                }
                // Not asked, or the window is gone.
                _ => None,
            };
            _ = editor.update(cx, |editor, cx| {
                let is_current = editor.is_highlight_request_current(&asked, &provider);
                let highlights = &mut editor.extras.lsp.document_highlights;
                match ranges {
                    Some(ranges) if is_current => highlights.ranges = ranges,
                    // Forget the request, so that the next layout asks again,
                    // unless a layout already did.
                    _ if highlights.asked == asked => highlights.asked = None,
                    _ => return,
                }
                cx.notify();
            });
        });
    }

    /// Whether `asked` is about the text and caret of now, and `provider` is
    /// still the provider.
    fn is_highlight_request_current(
        &self,
        asked: &Option<(u64, Range<usize>)>,
        provider: &Rc<dyn DocumentHighlightProvider>,
    ) -> bool {
        let current = self.extras.lsp.document_highlight_provider.as_ref();
        *asked == Some((self.document_revision, self.selected_range()))
            && current.is_some_and(|current| Rc::ptr_eq(current, provider))
    }

    /// Whether the editor asks for highlights and draws them. They belong to the
    /// caret, so they show where the selection does.
    fn shows_document_highlights(&self, window: &Window, cx: &App) -> bool {
        !self.disabled && window.is_window_active() && self.has_selection_focus(window, cx)
    }

    /// The highlights that reach the sorted, disjoint `spans`, with the color of
    /// their fill.
    pub(crate) fn document_highlight_fills(
        &self,
        spans: impl FnOnce() -> Vec<Range<usize>>,
        window: &Window,
        cx: &App,
    ) -> Vec<(Range<usize>, Hsla)> {
        let ranges = &self.extras.lsp.document_highlights.ranges;
        if ranges.is_empty() || !self.shows_document_highlights(window, cx) {
            return Vec::new();
        }

        // Without the hue of the selection, which the search matches share. Both
        // are painted above these fills.
        let color = self.editor_style.foreground;
        let mut fills = Vec::new();
        let mut next = 0;
        for span in spans() {
            next = next.max(ranges.partition_point(|(range, _)| range.end <= span.start));
            while let Some((range, is_write)) =
                ranges.get(next).filter(|(range, _)| range.start < span.end)
            {
                let opacity = if *is_write { 0.24 } else { 0.12 };
                fills.push((range.clone(), color.opacity(opacity)));
                next += 1;
            }
        }
        fills
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Editor, EditorState, Undo};
    use gpui::{
        AppContext as _, Entity, EntityInputHandler as _, IntoElement, Render, TestAppContext,
        VisualTestContext,
    };
    use lsp_types::Position;
    use std::cell::RefCell;

    fn highlight(line: u32, start: u32, end: u32, is_write: bool) -> DocumentHighlight {
        DocumentHighlight {
            range: lsp_types::Range::new(Position::new(line, start), Position::new(line, end)),
            kind: is_write.then_some(DocumentHighlightKind::WRITE),
        }
    }

    #[test]
    fn test_ranges_from_response() {
        // A column counts characters, so an emoji is one and not two.
        let text = Rope::from("😀 = 😀 + 1\r\nlast");
        let highlights = vec![
            highlight(1, 0, 99, false),
            highlight(0, 4, 7, false),
            // Read and written at once.
            highlight(0, 0, 1, false),
            highlight(0, 0, 1, true),
            // Overlaps the range before it.
            highlight(0, 6, 9, true),
            // Empty, inverted and past the end of the text.
            highlight(0, 8, 8, false),
            highlight(1, 3, 1, false),
            highlight(7, 0, 4, false),
        ];
        assert_eq!(
            ranges_from_response(&text, highlights),
            [
                (0..4, true),
                (7..13, false),
                (13..15, true),
                (17..21, false)
            ]
        );
    }

    #[test]
    fn combining_marks_alone_are_no_word() {
        let text = Rope::from("❤\u{fe0f} e\u{301} ");
        for (caret, expected) in [(0, false), (6, false), (7, true), (10, true), (11, false)] {
            assert_eq!(is_at_word(&text, &(caret..caret)), expected, "{caret}");
        }
    }

    #[test]
    fn a_word_is_read_up_to_a_limit() {
        let text = Rope::from("a".repeat(2 * MAX_NAME_LEN));
        assert!(is_at_word(&text, &(0..MAX_NAME_LEN)));
        assert!(!is_at_word(&text, &(0..MAX_NAME_LEN + 1)));
        assert!(is_at_word(&text, &(MAX_NAME_LEN..MAX_NAME_LEN)));

        let text = Rope::from("a".to_string() + &"\u{301}".repeat(MAX_NAME_LEN));
        assert!(!is_at_word(&text, &(text.len()..text.len())));
    }

    const TEXT: &str = "sum = a; sum::b + c";
    /// What [`Uses`] answers in any text: a write, and a range over two words.
    const USES: [(Range<usize>, bool); 2] = [(0..3, true), (9..15, false)];

    /// Answers with [`USES`], and records the offsets it is asked about and the
    /// last text.
    #[derive(Default)]
    struct Uses {
        latency: Duration,
        requests: RefCell<Vec<usize>>,
        text: RefCell<Rope>,
    }

    impl DocumentHighlightProvider for Uses {
        fn document_highlights(
            &self,
            text: &Rope,
            offset: usize,
            _: &mut Window,
            cx: &mut App,
        ) -> Task<Result<Vec<DocumentHighlight>>> {
            self.requests.borrow_mut().push(offset);
            self.text.replace(text.clone());
            let highlights = USES.map(|(range, is_write)| {
                highlight(0, range.start as u32, range.end as u32, is_write)
            });
            let latency = cx.background_executor().timer(self.latency);
            cx.spawn(async move |_| {
                latency.await;
                Ok(highlights.to_vec())
            })
        }
    }

    struct Harness(Entity<EditorState>);

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Editor::new(&self.0)
        }
    }

    /// Lets the time pass and draws a frame.
    fn wait(millis: u64, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(millis));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    struct Fixture {
        editor: Entity<EditorState>,
        provider: Rc<Uses>,
    }

    impl Fixture {
        /// A focused editor with the caret at the start of [`TEXT`], before the
        /// provider was asked.
        fn new(latency: Duration, cx: &mut TestAppContext) -> (Self, &mut VisualTestContext) {
            cx.update(crate::init);
            let provider = Rc::new(Uses {
                latency,
                ..Default::default()
            });
            let (view, cx) = cx.add_window_view(|window, cx| {
                Harness(cx.new(|cx| {
                    let mut state = EditorState::new(window, cx).default_value(TEXT);
                    state.lsp_mut().document_highlight_provider = Some(provider.clone());
                    state
                }))
            });
            let editor = view.read_with(cx, |view, _| view.0.clone());
            let fixture = Self { editor, provider };
            fixture.update(cx, |state, window, cx| {
                window.activate_window();
                state.focus(window, cx);
            });
            (fixture, cx)
        }

        /// Changes the editor and draws the next frame.
        fn update(
            &self,
            cx: &mut VisualTestContext,
            change: impl FnOnce(&mut EditorState, &mut Window, &mut Context<EditorState>),
        ) {
            cx.update(|window, cx| {
                self.editor
                    .update(cx, |state, cx| change(state, window, cx))
            });
            wait(0, cx);
        }

        fn select(&self, range: Range<usize>, cx: &mut VisualTestContext) {
            self.update(cx, |state, _, cx| state.set_selected_range(range, cx));
        }

        /// The offsets asked about since the last call.
        fn requests(&self) -> Vec<usize> {
            self.provider.requests.take()
        }

        /// The ranges that are highlighted now, and whether in the color of a write.
        fn highlighted(&self, cx: &mut VisualTestContext) -> Vec<(Range<usize>, bool)> {
            cx.update(|window, cx| {
                let state = self.editor.read(cx);
                let foreground = state.editor_style.foreground;
                state
                    .document_highlight_fills(|| vec![0..state.text.len()], window, cx)
                    .into_iter()
                    .map(|(range, color)| {
                        let is_write = color == foreground.opacity(0.24);
                        assert!(is_write || color == foreground.opacity(0.12));
                        (range, is_write)
                    })
                    .collect()
            })
        }
    }

    #[gpui::test]
    fn the_word_at_the_caret_is_asked_about(cx: &mut TestAppContext) {
        let (fixture, cx) = Fixture::new(Duration::ZERO, cx);

        // Once the caret has rested, not in every frame.
        wait(99, cx);
        assert!(fixture.requests().is_empty());
        wait(1, cx);
        wait(100, cx);
        assert_eq!(fixture.requests(), [0]);
        assert_eq!(fixture.highlighted(cx), USES);

        // A selection, whether the highlights stay, and the offset asked about.
        for (selection, stays, asked) in [
            // The end of another use, a place in it beside no word, a double
            // click on it, and a part of it.
            (15..15, true, None),
            (13..13, true, None),
            (9..12, true, None),
            (10..11, true, None),
            // Another word.
            (6..6, false, Some(6)),
            // Two words, although one use covers both.
            (9..15, false, None),
            // One word again, asked about at its start.
            (9..12, false, Some(9)),
            // The end of the text, beside its last word.
            (19..19, false, Some(19)),
            // Beside no word.
            (16..16, false, None),
        ] {
            fixture.select(selection.clone(), cx);
            assert_eq!(!fixture.highlighted(cx).is_empty(), stays, "{selection:?}");
            wait(100, cx);
            assert_eq!(fixture.requests(), Vec::from_iter(asked), "{selection:?}");
        }

        // Of two carets, the active one counts.
        fixture.update(cx, |state, _, cx| {
            state.set_selections(vec![(18..18, false), (6..6, false)], cx)
        });
        wait(100, cx);
        assert_eq!(fixture.requests(), [18]);
    }

    #[gpui::test]
    fn only_an_enabled_editor_with_focus_asks_and_highlights(cx: &mut TestAppContext) {
        type Switch = fn(&Fixture, bool, &mut VisualTestContext);
        let switches: [(&str, Switch); 3] = [
            ("focus", |fixture, on, cx| {
                fixture.update(cx, |state, window, cx| {
                    if on {
                        state.focus(window, cx);
                    } else {
                        window.blur(cx);
                    }
                })
            }),
            ("active window", |_, on, cx| {
                if on {
                    cx.update(|window, _| window.activate_window());
                } else {
                    cx.deactivate_window();
                }
                wait(0, cx);
            }),
            ("enabled", |fixture, on, cx| {
                fixture.update(cx, |state, window, cx| {
                    state.set_disabled(!on, cx);
                    state.focus(window, cx);
                })
            }),
        ];

        let (fixture, cx) = Fixture::new(Duration::ZERO, cx);
        // A read-only editor asks like any other.
        fixture.update(cx, |state, _, cx| state.set_readonly(true, cx));
        for (name, switch) in switches {
            fixture.select(18..18, cx);
            wait(100, cx);
            assert_eq!(fixture.requests(), [18], "{name}");
            switch(&fixture, false, cx);
            assert!(fixture.highlighted(cx).is_empty(), "{name}");
            switch(&fixture, true, cx);
            assert_eq!(fixture.highlighted(cx), USES, "{name}");

            // Off while the caret rests, which leaves the request for later.
            fixture.select(6..6, cx);
            wait(50, cx);
            switch(&fixture, false, cx);
            wait(100, cx);
            assert!(fixture.requests().is_empty(), "{name}");
            switch(&fixture, true, cx);
            wait(100, cx);
            assert_eq!(fixture.requests(), [6], "{name}");
        }
    }

    #[gpui::test]
    fn edits_and_another_provider_ask_again(cx: &mut TestAppContext) {
        let (fixture, cx) = Fixture::new(Duration::ZERO, cx);
        wait(100, cx);
        assert_eq!(fixture.requests(), [0]);
        assert_eq!(fixture.highlighted(cx), USES);

        let asks_again_at = |offset: usize, cx: &mut VisualTestContext| {
            wait(0, cx);
            assert!(fixture.highlighted(cx).is_empty());
            wait(100, cx);
            assert_eq!(fixture.requests(), [offset]);
            let text = fixture.editor.read_with(cx, |state, _| state.text.clone());
            assert_eq!(*fixture.provider.text.borrow(), text);
            assert_eq!(fixture.highlighted(cx), USES);
        };
        cx.simulate_input("n");
        asks_again_at(1, cx);
        cx.dispatch_action(Undo);
        asks_again_at(0, cx);

        // The preedit of an input method asks nothing, and its commit does.
        fixture.update(cx, |state, window, cx| {
            state.replace_and_mark_text_in_range(None, "に", None, window, cx)
        });
        assert!(fixture.highlighted(cx).is_empty());
        wait(100, cx);
        assert!(fixture.requests().is_empty());
        fixture.update(cx, |state, window, cx| {
            state.replace_text_in_range(None, "n", window, cx)
        });
        asks_again_at(1, cx);

        let other = Rc::new(Uses::default());
        fixture.update(cx, |state, _, cx| {
            state.lsp_mut().document_highlight_provider = Some(other.clone());
            state.refresh(cx);
        });
        assert!(fixture.highlighted(cx).is_empty());
        wait(100, cx);
        assert_eq!(other.requests.take(), [1]);
        assert_eq!(fixture.highlighted(cx), USES);
        fixture.update(cx, |state, _, cx| {
            state.lsp_mut().document_highlight_provider = None;
            cx.notify();
        });
        assert!(fixture.highlighted(cx).is_empty());
    }

    #[gpui::test]
    fn late_answers_are_dropped(cx: &mut TestAppContext) {
        let (fixture, cx) = Fixture::new(Duration::from_millis(50), cx);

        // The caret has moved since the last layout: its old place is not asked
        // about, and the new one is after the next layout.
        fixture.editor.update(cx, |state, _| state.set_cursor_to(6));
        wait(100, cx);
        assert!(fixture.requests().is_empty());
        wait(100, cx);
        assert_eq!(fixture.requests(), [6]);

        // The caret moves on while the answer is on its way.
        fixture.select(18..18, cx);
        wait(50, cx);
        assert!(fixture.highlighted(cx).is_empty());
        wait(50, cx);
        assert_eq!(fixture.requests(), [18]);

        // The answer comes between the move of the caret and the next layout.
        fixture
            .editor
            .update(cx, |state, _| state.set_cursor_to(13));
        wait(50, cx);
        assert!(fixture.highlighted(cx).is_empty());

        // Without focus, the caret leaves its place and comes back while the
        // answer is on its way. The request is gone, and focus makes another.
        fixture.select(18..18, cx);
        wait(100, cx);
        assert_eq!(fixture.requests(), [18]);
        fixture.update(cx, |_, window, cx| window.blur(cx));
        fixture.select(6..6, cx);
        fixture.select(18..18, cx);
        fixture.update(cx, |state, window, cx| state.focus(window, cx));
        wait(100, cx);
        assert_eq!(fixture.requests(), [18]);
        wait(50, cx);
        assert_eq!(fixture.highlighted(cx), USES);
    }

    #[gpui::test]
    fn closing_the_window_forgets_its_request(cx: &mut TestAppContext) {
        let (fixture, cx) = Fixture::new(Duration::ZERO, cx);
        cx.update(|window, _| window.remove_window());

        // Another window shows the same editor.
        let editor = fixture.editor.clone();
        cx.add_window(|_, _| Harness(editor))
            .update(cx, |view, window, cx| {
                window.activate_window();
                view.0.update(cx, |state, cx| state.focus(window, cx));
            })
            .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(fixture.requests().is_empty());

        // Forgetting the request redraws that window, and it asks.
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(fixture.requests(), [0]);
    }
}
