//! Inlay hints: labels drawn between characters that are not part of the
//! text. The caret steps over them, clicks land beside them, and selection,
//! copy and editing see only the text.

use std::{ops::Range, rc::Rc, time::Duration};

use gpui_kit::{
    App, AppContext, Context, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    Result, Task, TestAppContext, Window, WindowHandle,
    component::input::{Editor, EditorState, InlayHintProvider, Rope},
    div, point,
    prelude::*,
    px, size,
    test::TestWindowExt,
};
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel, Position};

use crate::common;

const TEXT: &str = "let total = len(items);";
/// `: usize` follows `total`, which ends here.
const TYPE_HINT: usize = 9;
/// `list: ` names the argument `items`, which starts here.
const PARAMETER_HINT: usize = 16;

fn hint(offset: usize, label: &str, kind: InlayHintKind) -> InlayHint {
    InlayHint {
        position: Position::new(0, offset as u32),
        label: InlayHintLabel::String(label.into()),
        kind: Some(kind),
        text_edits: None,
        tooltip: None,
        padding_left: None,
        padding_right: None,
        data: None,
    }
}

fn hints() -> Vec<InlayHint> {
    let mut parameter = hint(PARAMETER_HINT, "list:", InlayHintKind::PARAMETER);
    parameter.padding_right = Some(true);
    vec![hint(TYPE_HINT, ": usize", InlayHintKind::TYPE), parameter]
}

/// Answers every request with the same hints, whatever the text.
struct Hints(Vec<InlayHint>);

impl InlayHintProvider for Hints {
    fn inlay_hints(
        &self,
        _: &Rope,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<Vec<InlayHint>>> {
        Task::ready(Ok(self.0.clone()))
    }
}

struct HintEditor {
    state: Entity<EditorState>,
}

impl Render for HintEditor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .child(Editor::new(&self.state).size_full())
    }
}

struct Fixture {
    handle: WindowHandle<gpui_kit::base::Root>,
    state: Entity<EditorState>,
}

impl Fixture {
    fn new(cx: &mut TestAppContext, text: &str, hints: Vec<InlayHint>, soft_wrap: bool) -> Self {
        cx.update(gpui_kit::init);
        let text = text.to_string();
        let (handle, view) =
            common::open_window(cx, Some(size(px(800.), px(480.))), |window, cx| {
                cx.new(|cx| HintEditor {
                    state: cx.new(|cx| {
                        let mut state = EditorState::new(window, cx).language("plaintext");
                        state.set_soft_wrap(soft_wrap, window, cx);
                        state.set_value(text, window, cx);
                        state.lsp_mut().inlay_hint_provider = Some(Rc::new(Hints(hints)));
                        state
                    }),
                })
            });
        let state = cx.update(|cx| view.read(cx).state.clone());
        cx.update_window(handle.into(), |_, window, _| window.activate_window())
            .unwrap();
        let fixture = Self { handle, state };
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(("input", fixture.state.entity_id()), cx);
        })
        .unwrap();
        // Let the provider's debounced request run, and lay out its answer.
        fixture.settle(cx);
        cx.background_executor
            .advance_clock(Duration::from_millis(100));
        fixture.settle(cx);
        fixture
    }

    fn settle(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        cx.update_window(self.handle.into(), |_, window, cx| window.press(key, cx))
            .unwrap();
        self.settle(cx);
    }

    fn input(&self, text: &str, cx: &mut TestAppContext) {
        cx.update_window(self.handle.into(), |_, window, cx| window.input(text, cx))
            .unwrap();
        self.settle(cx);
    }

    fn select(&self, range: Range<usize>, cx: &mut TestAppContext) {
        self.state
            .update(cx, |state, cx| state.set_selected_range(range, cx));
        self.settle(cx);
    }

    fn cursor(&self, cx: &mut TestAppContext) -> usize {
        self.state.read_with(cx, |state, _| state.cursor())
    }

    fn value(&self, cx: &mut TestAppContext) -> String {
        self.state
            .read_with(cx, |state, _| state.value().to_string())
    }

    /// Where the caret is drawn at each offset of the text.
    fn caret_xs(&self, cx: &mut TestAppContext) -> Vec<Pixels> {
        let len = self.value(cx).len();
        (0..=len)
            .map(|offset| {
                self.select(offset..offset, cx);
                self.state
                    .read_with(cx, |state, _| state.cursor_layout().unwrap().0.left())
            })
            .collect()
    }

    fn click(&self, x: Pixels, cx: &mut TestAppContext) {
        use gpui_kit::InputEvent as _;

        let y = self
            .state
            .read_with(cx, |state, _| state.cursor_layout().unwrap().0.center().y);
        let position = point(x, y);
        cx.update_window(self.handle.into(), |_, window, cx| {
            window.dispatch_event(
                MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
        self.settle(cx);
    }

    fn display_rows(&self, cx: &mut TestAppContext) -> usize {
        self.state
            .read_with(cx, |state, _| state.display_map().display_row_count())
    }
}

/// Caret positions add up fragment widths, so they may differ from a single shaped line
/// in the last bits.
fn assert_close(a: Pixels, b: Pixels, message: &str) {
    assert!((a - b).abs() < px(0.01), "{message}: {a:?} != {b:?}");
}

/// How far the hints move the caret at each offset of [`TEXT`].
fn shifts(cx: &mut TestAppContext) -> (Vec<Pixels>, Vec<Pixels>) {
    let plain = Fixture::new(cx, TEXT, Vec::new(), false).caret_xs(cx);
    let hinted = Fixture::new(cx, TEXT, hints(), false).caret_xs(cx);
    let shifts = hinted.iter().zip(&plain).map(|(a, b)| *a - *b).collect();
    (hinted, shifts)
}

#[gpui_kit::test]
fn hints_move_the_text_after_them_and_the_caret_steps_over_them(cx: &mut TestAppContext) {
    let (_, shifts) = shifts(cx);
    let type_width = shifts[TYPE_HINT + 1];
    let both_widths = shifts[PARAMETER_HINT];
    assert!(type_width > px(0.));
    assert!(both_widths > type_width);

    // The caret at a type hint is drawn before it, and at a parameter hint after it.
    for (offset, shift) in shifts.iter().enumerate() {
        let expected = if offset <= TYPE_HINT {
            px(0.)
        } else if offset < PARAMETER_HINT {
            type_width
        } else {
            both_widths
        };
        assert_close(*shift, expected, &format!("offset {offset}"));
    }

    // Each arrow key press moves one character; none is spent on a hint.
    let fixture = Fixture::new(cx, TEXT, hints(), false);
    fixture.select(0..0, cx);
    for offset in 1..=TEXT.len() {
        fixture.press("right", cx);
        assert_eq!(fixture.cursor(cx), offset);
    }
    for offset in (0..TEXT.len()).rev() {
        fixture.press("left", cx);
        assert_eq!(fixture.cursor(cx), offset);
    }
    assert_eq!(fixture.value(cx), TEXT);
}

#[gpui_kit::test]
fn selecting_across_hints_selects_and_copies_only_the_text(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, TEXT, hints(), false);
    fixture.select(TYPE_HINT - 1..TYPE_HINT - 1, cx);
    for _ in 0..10 {
        fixture.press("shift-right", cx);
    }
    let selected = TYPE_HINT - 1..PARAMETER_HINT + 2;
    assert_eq!(
        fixture
            .state
            .read_with(cx, |state, _| state.selected_range()),
        selected
    );
    fixture.press("secondary-c", cx);
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some(&TEXT[selected.clone()])
    );

    fixture.press("secondary-a", cx);
    fixture.press("secondary-c", cx);
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some(TEXT)
    );

    fixture.select(selected.clone(), cx);
    fixture.press("secondary-x", cx);
    assert_eq!(
        fixture.value(cx),
        format!("{}{}", &TEXT[..selected.start], &TEXT[selected.end..])
    );
}

#[gpui_kit::test]
fn a_click_on_a_hint_places_the_caret_at_its_offset(cx: &mut TestAppContext) {
    let (hinted, shifts) = shifts(cx);
    let type_width = shifts[TYPE_HINT + 1];
    let parameter_width = shifts[PARAMETER_HINT] - shifts[PARAMETER_HINT - 1];
    let type_hint = hinted[TYPE_HINT]..hinted[TYPE_HINT] + type_width;
    let parameter_hint = hinted[PARAMETER_HINT] - parameter_width..hinted[PARAMETER_HINT];

    let fixture = Fixture::new(cx, TEXT, hints(), false);
    for (span, offset) in [(type_hint, TYPE_HINT), (parameter_hint, PARAMETER_HINT)] {
        for fraction in [0.1, 0.9] {
            fixture.select(0..0, cx);
            fixture.click(span.start + (span.end - span.start) * fraction, cx);
            assert_eq!(
                fixture.cursor(cx),
                offset,
                "{fraction} into the hint at {offset}"
            );
        }
    }
    assert_eq!(fixture.value(cx), TEXT);
}

#[gpui_kit::test]
fn typing_at_a_hint_goes_where_the_caret_is_drawn(cx: &mut TestAppContext) {
    let (_, shifts) = shifts(cx);
    let type_width = shifts[TYPE_HINT + 1];
    let parameter_width = shifts[PARAMETER_HINT] - shifts[PARAMETER_HINT - 1];
    // Hints keep their place until the provider answers again; the clock is not
    // advanced after typing, so these hints are the ones moved by the edits.
    let fixture = Fixture::new(cx, TEXT, hints(), false);
    let gap = |xs: &[Pixels], offset: usize| xs[offset + 1] - xs[offset];

    // Before a type hint: the new text joins `total`, and the hint follows it.
    fixture.select(TYPE_HINT..TYPE_HINT, cx);
    fixture.input("s", cx);
    assert_eq!(fixture.value(cx), "let totals = len(items);");
    let xs = fixture.caret_xs(cx);
    assert!(gap(&xs, TYPE_HINT) < type_width);
    assert!(gap(&xs, TYPE_HINT + 1) > type_width);

    // After a parameter hint: the new text joins `items`, and the hint stays before it.
    let parameter = PARAMETER_HINT + 1;
    fixture.select(parameter..parameter, cx);
    fixture.input("&", cx);
    assert_eq!(fixture.value(cx), "let totals = len(&items);");
    let xs = fixture.caret_xs(cx);
    assert!(gap(&xs, parameter - 1) > parameter_width);
    assert!(gap(&xs, parameter) < parameter_width);

    // Replacing the text on both sides of a hint removes it.
    fixture.select(TYPE_HINT..TYPE_HINT + 2, cx);
    fixture.input("S", cx);
    assert_eq!(fixture.value(cx), "let totalS= len(&items);");
    let xs = fixture.caret_xs(cx);
    assert!((0..parameter - 2).all(|offset| gap(&xs, offset) < type_width));
    assert!(gap(&xs, parameter - 2) > parameter_width);
}

const END_OF_ROW: &str = if cfg!(target_os = "macos") {
    "cmd-right"
} else {
    "end"
};

#[gpui_kit::test]
fn soft_wrap_makes_room_for_hints(cx: &mut TestAppContext) {
    // Find how many characters fill one row, without measuring any glyph.
    let probe = Fixture::new(cx, &"x".repeat(600), Vec::new(), true);
    probe.select(0..0, cx);
    probe.press(END_OF_ROW, cx);
    let row = "x".repeat(probe.cursor(cx));

    let plain = Fixture::new(cx, &row, Vec::new(), true);
    assert_eq!(plain.display_rows(cx), 1);

    let hinted = Fixture::new(cx, &row, vec![hint(0, "abc", InlayHintKind::TYPE)], true);
    assert_eq!(hinted.display_rows(cx), 2);
    let top = |offset: usize, cx: &mut TestAppContext| {
        hinted.select(offset..offset, cx);
        hinted
            .state
            .read_with(cx, |state, _| state.cursor_layout().unwrap().0.top())
    };
    assert!(top(row.len(), cx) > top(0, cx));
    assert_eq!(hinted.value(cx), row);

    // So does a hint after the last character.
    let hinted = Fixture::new(
        cx,
        &row,
        vec![hint(row.len(), "abc", InlayHintKind::TYPE)],
        true,
    );
    assert_eq!(hinted.display_rows(cx), 2);

    // A line with a hint is measured as drawn, with its tabs expanded: two columns short
    // of a row, it wraps once a three-column hint is added.
    let xs = Fixture::new(cx, "\tx", Vec::new(), true).caret_xs(cx);
    let tab = ((xs[1] - xs[0]) / (xs[2] - xs[1])).round() as usize;
    assert!(tab > 1);
    let indented = format!("\t{}", "x".repeat(row.len() - tab - 2));
    let plain = Fixture::new(cx, &indented, Vec::new(), true);
    assert_eq!(plain.display_rows(cx), 1);
    let hinted = Fixture::new(
        cx,
        &indented,
        vec![hint(1, "abc", InlayHintKind::TYPE)],
        true,
    );
    assert_eq!(hinted.display_rows(cx), 2);

    // Text after a hint is drawn as its own piece, whose tab stops start after the hint,
    // and is measured the same way: here the row is one column wider than it fits.
    let tabbed = format!("x\t{}", "x".repeat(row.len() - tab - 3));
    let hinted = Fixture::new(cx, &tabbed, vec![hint(1, "abc", InlayHintKind::TYPE)], true);
    assert_eq!(hinted.display_rows(cx), 2);
}

#[gpui_kit::test]
fn wrapped_rows_line_up_with_the_text_not_a_hint_before_it(cx: &mut TestAppContext) {
    let text = format!("  {}", "xx ".repeat(200));
    // Where the caret is drawn after the first character of the second row.
    let second_row_x = |fixture: &Fixture, cx: &mut TestAppContext| {
        fixture.select(0..0, cx);
        fixture.press(END_OF_ROW, cx);
        let start = fixture.cursor(cx) + 1;
        fixture.select(start..start, cx);
        fixture
            .state
            .read_with(cx, |state, _| state.cursor_layout().unwrap().0.left())
    };

    let plain = Fixture::new(cx, &text, Vec::new(), true);
    let mut parameter = hint(2, "list:", InlayHintKind::PARAMETER);
    parameter.padding_right = Some(true);
    let hinted = Fixture::new(cx, &text, vec![parameter], true);
    assert!(hinted.display_rows(cx) > 1);
    assert_close(
        second_row_x(&hinted, cx),
        second_row_x(&plain, cx),
        "second row",
    );
}

#[gpui_kit::test]
fn an_edit_drops_the_answer_of_a_removed_provider(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "abcd", vec![hint(3, ": x", InlayHintKind::TYPE)], false);
    fixture.select(4..4, cx);
    fixture.input("e", cx);
    // The provider goes away before it is asked, and the next edit has nobody to ask.
    fixture
        .state
        .update(cx, |state, _| state.lsp_mut().inlay_hint_provider = None);
    fixture.press("secondary-a", cx);
    fixture.input("ééé", cx);
    // Its answer would now be in the middle of a character.
    cx.background_executor
        .advance_clock(Duration::from_millis(100));
    fixture.settle(cx);

    let plain = Fixture::new(cx, "ééé", Vec::new(), false);
    let end = |fixture: &Fixture, cx: &mut TestAppContext| {
        fixture.select(6..6, cx);
        fixture
            .state
            .read_with(cx, |state, _| state.cursor_layout().unwrap().0.left())
    };
    assert_close(end(&fixture, cx), end(&plain, cx), "end of the text");
}
