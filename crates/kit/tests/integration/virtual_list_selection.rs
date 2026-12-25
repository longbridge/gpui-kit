//! Text selected across the rows of a virtual list, which draws only those in
//! view.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use crate::common;
use gpui_kit::base::text::{TextView, TextViewState};
use gpui_kit::{
    AnyElement, AnyWindowHandle, AppContext as _, Context, ElementId, Entity, ListAlignment,
    ListState, LongPressEvent, Modifiers, MouseButton, Pixels, Point, Render, ScrollDelta,
    ScrollEvent, TestAppContext, TouchPhase, UniformListScrollHandle, VisualTestContext, Window,
    base::{
        ElementExt as _, SelectableText, SelectionEdge, TextSelection, TextViewStyle,
        VirtualListScrollHandle, h_virtual_list,
    },
    div, list, point,
    prelude::*,
    px, size, uniform_list,
};

const ROW_HEIGHT: Pixels = px(40.);
const SELECTION: u32 = 0x20f0b0;
const COPY_SENTINEL: &str = "NOTHING_COPIED";

#[derive(Clone, Copy, PartialEq)]
enum RowText {
    /// The view keeps its document in the element's own state.
    Markdown,
    /// The application keeps the document of each row.
    MarkdownState,
    Plain,
}

struct Rows {
    kind: RowText,
    rows: Rc<Vec<usize>>,
    states: Rc<Vec<Entity<TextViewState>>>,
    uniform: UniformListScrollHandle,
    /// Rows of different heights, in GPUI's `list`, which also draws some
    /// just out of view.
    list: Option<ListState>,
    header: bool,
    row_height: Pixels,
    /// Clips the text of each row to the row, as a card or a bubble does.
    clipped: bool,
    /// Selectable text over the whole window that does not scroll.
    overlay: bool,
    /// Draws every row, in a plain scroll container.
    draws_all: bool,
    /// Draws every row, clipped to just as many.
    fits_rows: bool,
    /// Other text that scrolls, beside the list.
    sidebar: bool,
    /// What the list gives up at the bottom.
    composer: Pixels,
}

fn row_text(row: usize) -> String {
    format!("Row {row}: some text to select")
}

fn row_height(row: usize) -> Pixels {
    ROW_HEIGHT + px((row % 3) as f32 * 10.)
}

impl Rows {
    fn row(kind: RowText, row: usize, states: &[Entity<TextViewState>]) -> AnyElement {
        let style = TextViewStyle::default().with_selection(gpui_kit::rgb(SELECTION).into());
        match kind {
            RowText::Markdown => TextView::markdown(("row", row), row_text(row))
                .selectable(true)
                .style(style)
                .into_any_element(),
            RowText::MarkdownState => TextView::new(&states[row])
                .selectable(true)
                .style(style)
                .into_any_element(),
            RowText::Plain => SelectableText::new(("row", row), row_text(row))
                .in_paint_order()
                .selection_color(gpui_kit::rgb(SELECTION).into())
                .into_any_element(),
        }
    }
}

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (kind, rows, states) = (self.kind, self.rows.clone(), self.states.clone());
        let (uniform_height, clipped) = (self.row_height, self.clipped);
        let content = match &self.list {
            _ if self.fits_rows => div()
                .overflow_hidden()
                .children(
                    rows.iter()
                        .map(|row| div().h(ROW_HEIGHT).child(Self::row(kind, *row, &states))),
                )
                .into_any_element(),
            _ if self.draws_all => div()
                .id("all-rows")
                .size_full()
                .overflow_y_scroll()
                .children(
                    rows.iter()
                        .map(|row| div().h(ROW_HEIGHT).child(Self::row(kind, *row, &states))),
                )
                .into_any_element(),
            Some(state) => list(state.clone(), move |ix, _, _| {
                div()
                    .h(row_height(rows[ix]))
                    .when(clipped, |this| this.overflow_hidden())
                    .child(Self::row(kind, rows[ix], &states))
                    .into_any_element()
            })
            .size_full()
            .into_any_element(),
            None => uniform_list("rows", rows.len(), move |range, _, _| {
                range
                    .map(|ix| {
                        div()
                            .h(uniform_height)
                            .when(clipped, |this| this.overflow_hidden())
                            .child(Self::row(kind, rows[ix], &states))
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(&self.uniform)
            .size_full()
            .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.header, |this| {
                this.child(
                    div().h(ROW_HEIGHT).flex_none().child(
                        TextView::markdown("header", "Header")
                            .selectable(true)
                            .style(TextViewStyle::default()),
                    ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pb(self.composer)
                    .flex()
                    .flex_row()
                    .child(div().flex_1().h_full().child(content))
                    .when(self.sidebar, |this| {
                        this.child(
                            div()
                                .id("sidebar")
                                .w(px(120.))
                                .h_full()
                                .overflow_y_scroll()
                                .children((0..30usize).map(|ix| {
                                    div().h(ROW_HEIGHT).flex_none().child(
                                        TextView::markdown(("side", ix), format!("Side {ix}"))
                                            .selectable(true)
                                            .style(TextViewStyle::default()),
                                    )
                                }))
                                .contain_text_selection("sidebar-text"),
                        )
                    }),
            )
            .when(self.overlay, |this| {
                this.child(
                    div().absolute().right_0().bottom_0().child(
                        TextView::markdown("overlay", "Overlay")
                            .selectable(true)
                            .style(TextViewStyle::default()),
                    ),
                )
            })
    }
}

/// Any other layout.
struct Page(Rc<dyn Fn() -> AnyElement>);

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        (self.0)()
    }
}

fn text(kind: RowText, id: impl Into<ElementId>, text: String) -> AnyElement {
    let color = gpui_kit::rgb(SELECTION).into();
    match kind {
        RowText::Plain => SelectableText::new(id, text)
            .in_paint_order()
            .selection_color(color)
            .into_any_element(),
        _ => TextView::markdown(id, text)
            .selectable(true)
            .style(TextViewStyle::default().with_selection(color))
            .into_any_element(),
    }
}

struct Fixture<V = Rows> {
    view: Entity<V>,
    cx: VisualTestContext,
}

impl Fixture<Page> {
    fn page(content: impl Fn() -> AnyElement + 'static, cx: &mut TestAppContext) -> Self {
        cx.update(gpui_kit::init);
        let (window, view) =
            common::open_window(cx, None, |_, cx| cx.new(|_| Page(Rc::new(content))));
        Self::open(window.into(), view, cx)
    }
}

impl Fixture {
    fn new(kind: RowText, cx: &mut TestAppContext) -> Self {
        Self::build(kind, false, false, cx)
    }

    fn build(kind: RowText, uneven: bool, header: bool, cx: &mut TestAppContext) -> Self {
        cx.update(gpui_kit::init);
        let (window, view) = common::open_window(cx, None, |_, cx| {
            cx.new(|cx| {
                let states = match kind {
                    RowText::MarkdownState => (0..200)
                        .map(|row| cx.new(|cx| TextViewState::markdown(&row_text(row), cx)))
                        .collect(),
                    _ => Vec::new(),
                };
                Rows {
                    kind,
                    rows: Rc::new((0..200).collect()),
                    states: Rc::new(states),
                    uniform: UniformListScrollHandle::new(),
                    list: uneven.then(|| ListState::new(200, ListAlignment::Top, px(100.))),
                    header,
                    row_height: ROW_HEIGHT,
                    clipped: false,
                    overlay: false,
                    draws_all: false,
                    fits_rows: false,
                    sidebar: false,
                    composer: px(0.),
                }
            })
        });
        Self::open(window.into(), view, cx)
    }

    fn set_rows(&mut self, rows: Vec<usize>) {
        self.change(|view| view.rows = Rc::new(rows));
    }
}

impl<V: Render> Fixture<V> {
    fn open(window: AnyWindowHandle, view: Entity<V>, cx: &mut TestAppContext) -> Self {
        let cx = VisualTestContext::from_window(window, cx);
        cx.simulate_resize(size(px(600.), px(400.)));
        let mut this = Self { view, cx };
        this.draw();
        this.draw();
        this
    }

    fn draw(&mut self) {
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    fn press(&mut self, position: Point<Pixels>) {
        self.cx
            .simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        self.draw();
    }

    fn move_to(&mut self, position: Point<Pixels>) {
        self.cx
            .simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
        self.draw();
    }

    fn release(&mut self, position: Point<Pixels>) {
        self.cx
            .simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        self.draw();
    }

    /// Selects from before the first character at `from` to past the last one
    /// at `to`, both heights in the window.
    fn select(&mut self, from: Pixels, to: Pixels) {
        self.press(point(px(1.), from));
        self.move_to(point(px(400.), to));
        self.release(point(px(400.), to));
    }

    /// Turns the wheel over the list, in steps, by `distance` down in all.
    fn scroll(&mut self, distance: f32) {
        let steps = (distance.abs() / 60.).ceil();
        for _ in 0..steps as usize {
            self.scroll_at_once(distance / steps);
        }
    }

    fn scroll_at_once(&mut self, distance: f32) {
        self.wheel(point(px(300.), px(200.)), distance);
    }

    fn wheel(&mut self, position: Point<Pixels>, distance: f32) {
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(-distance))),
            ..Default::default()
        });
        self.draw();
        // The rows drawn again take the selection over once they painted.
        self.draw();
    }

    /// What Copy writes, less the blank lines Markdown copies between rows.
    fn copy(&mut self) -> String {
        self.cx.update(|_, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(COPY_SENTINEL.into()));
        });
        self.cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        self.cx.run_until_parked();
        let copied = self.cx.update(|_, cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default()
        });
        copied
            .lines()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The top of each row drawn selected.
    fn highlights(&mut self) -> Vec<f32> {
        self.cx.update(|window, _| {
            let background: gpui_kit::Background = gpui_kit::rgb(SELECTION).into();
            let mut tops = window
                .painted_quads()
                .iter()
                .filter(|quad| quad.background == background)
                .map(|quad| quad.bounds.origin.y.0 / window.scale_factor())
                .collect::<Vec<_>>();
            tops.sort_by(f32::total_cmp);
            tops.dedup();
            tops
        })
    }

    fn change(&mut self, change: impl FnOnce(&mut V)) {
        self.view.update(&mut self.cx, |view, cx| {
            change(view);
            cx.notify();
        });
        self.draw();
        self.draw();
    }

    fn has_selection(&mut self) -> bool {
        self.cx.update(TextSelection::has_selection)
    }
}

fn lines(rows: impl IntoIterator<Item = usize>) -> String {
    rows.into_iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n")
}

const KINDS: [RowText; 3] = [RowText::Markdown, RowText::MarkdownState, RowText::Plain];

#[gpui_kit::test]
fn a_selection_outlives_the_rows_at_its_ends(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.select(px(41.), px(330.));
        let selected = lines(1..=8);
        assert_eq!(list.copy(), selected);
        let highlights = list.highlights();
        assert_eq!(highlights.len(), 8);

        // The first rows leave, the last ones stay.
        list.scroll(160.);
        assert_eq!(list.highlights().len(), 5, "rows 4 to 8");
        assert_eq!(list.copy(), selected);

        // All of them leave.
        list.scroll(600.);
        assert_eq!(list.highlights(), Vec::<f32>::new());
        assert_eq!(list.copy(), selected);

        // And come back, from the last to the first.
        list.scroll(-600.);
        assert_eq!(list.highlights().len(), 5);
        assert_eq!(list.copy(), selected);
        list.scroll(-160.);
        assert_eq!(list.highlights(), highlights);
        assert_eq!(list.copy(), selected);
    }
}

#[gpui_kit::test]
fn a_selection_keeps_the_characters_it_ends_at(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        // From within row 5 up to within row 2.
        list.press(point(px(60.), px(210.)));
        list.move_to(point(px(90.), px(90.)));
        list.release(point(px(90.), px(90.)));
        let selected = list.copy();
        assert!(!selected.starts_with("Row 2"), "{selected}");
        assert!(!selected.ends_with("select"), "{selected}");
        assert_eq!(selected.lines().count(), 4);

        for distance in [90., 60., 400., -400., -60., -90.] {
            list.scroll(distance);
            assert_eq!(list.copy(), selected, "after scrolling by {distance}");
        }
        assert_eq!(list.highlights().len(), 4);
    }
}

#[gpui_kit::test]
fn a_selection_leaves_by_the_bottom_too(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.scroll(800.);
        list.select(px(41.), px(330.));
        let selected = lines(21..=28);
        assert_eq!(list.copy(), selected);
        for distance in [-120., -400., 400., 120.] {
            list.scroll(distance);
            assert_eq!(list.copy(), selected, "after scrolling by {distance}");
        }
        assert_eq!(list.highlights().len(), 8);
    }
}

#[gpui_kit::test]
fn a_drag_that_scrolls_selects_more_than_is_in_view(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.press(point(px(1.), px(41.)));
        list.move_to(point(px(400.), px(50.)));
        // The pointer stays near the top, where the rows leave.
        list.scroll(1200.);
        list.move_to(point(px(400.), px(330.)));
        list.release(point(px(400.), px(330.)));
        assert_eq!(list.copy(), lines(1..=38));

        // Back at the anchor and past it, the selection turns around.
        list.scroll(-1200.);
        assert_eq!(list.copy(), lines(1..=38));
    }
}

#[gpui_kit::test]
fn a_drag_scrolled_back_drops_the_rows_past_the_pointer(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.scroll(800.);
        list.press(point(px(1.), px(41.)));
        list.move_to(point(px(400.), px(90.)));
        list.scroll(600.);
        list.scroll(-1200.);
        // Row 21 is the anchor, out of view below; the pointer is on row 7.
        list.move_to(point(px(1.), px(90.)));
        list.release(point(px(1.), px(90.)));
        assert_eq!(list.copy(), lines(7..=20));
    }
}

#[gpui_kit::test]
fn rows_of_different_heights_keep_their_selection(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::build(kind, true, true, cx);
        // From the header down into the list.
        list.select(px(1.), px(330.));
        let selected = list.copy();
        assert!(selected.starts_with("Header"), "{selected}");
        let highlights = list.highlights();
        for distance in [200., 700., -700., -200.] {
            list.scroll(distance);
            assert_eq!(list.copy(), selected, "after scrolling by {distance}");
        }
        assert_eq!(list.highlights(), highlights);
    }
}

#[gpui_kit::test]
fn a_removed_row_still_ends_the_selection(cx: &mut TestAppContext) {
    for kind in KINDS {
        let without = |removed: usize| (0..200).filter(|row| *row != removed).collect::<Vec<_>>();

        // In view, in the middle and at the very top, where removing a row
        // moves the others as a scroll does.
        for removed in [1, 0] {
            let mut list = Fixture::new(kind, cx);
            list.select(px(removed as f32 * 40. + 1.), px(330.));
            assert_eq!(list.copy(), lines(removed..=8));
            list.set_rows(without(removed));
            assert!(!list.has_selection());
            list.set_rows((0..200).collect());
            assert!(!list.has_selection());
        }

        // Nor does a scroll that scrolled nothing explain where it went.
        let mut list = Fixture::new(kind, cx);
        list.select(px(1.), px(330.));
        for distance in [0., -60.] {
            list.cx.simulate_event(ScrollEvent {
                position: point(px(300.), px(200.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(-distance))),
                ..Default::default()
            });
        }
        list.cx.executor().advance_clock(Duration::from_secs(1));
        list.set_rows(without(0));
        assert!(!list.has_selection());

        // Out of view, as soon as its place comes back into view.
        let mut list = Fixture::new(kind, cx);
        list.select(px(41.), px(330.));
        list.scroll(160.);
        assert_eq!(list.copy(), lines(1..=8));
        list.set_rows(without(1));
        list.scroll(-160.);
        assert!(!list.has_selection());
    }
}

#[gpui_kit::test]
fn a_jump_past_every_row_in_view_clears_the_selection(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.select(px(41.), px(330.));
        list.scroll_at_once(4000.);
        assert!(!list.has_selection());
        assert_eq!(list.copy(), COPY_SENTINEL);
    }
}

#[gpui_kit::test]
fn a_press_after_scrolling_starts_over(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.select(px(41.), px(330.));
        list.scroll(600.);
        list.select(px(41.), px(90.));
        assert_eq!(list.copy(), lines(16..=17));
    }
}

/// The rows between a row out of view and the one clicked may never have been
/// selected, so there is no text of theirs to copy.
#[gpui_kit::test]
fn a_shift_click_far_from_the_selection_starts_over(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.select(px(41.), px(130.));
        list.scroll(1200.);
        let position = point(px(400.), px(90.));
        let shift = Modifiers::shift();
        list.cx
            .simulate_mouse_down(position, MouseButton::Left, shift);
        list.draw();
        list.cx
            .simulate_mouse_up(position, MouseButton::Left, shift);
        list.draw();
        assert!(!list.has_selection());
    }
}

#[gpui_kit::test]
fn a_drag_held_at_the_edge_scrolls_and_selects_every_row(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        // Rows without a gap: the edge that scrolls is one that cuts text off.
        list.change(|view| view.row_height = px(26.));
        list.press(point(px(1.), px(1.)));
        list.move_to(point(px(400.), px(396.)));
        for _ in 0..400 {
            list.cx.executor().advance_clock(Duration::from_millis(16));
            list.cx.run_until_parked();
            list.draw();
        }
        list.release(point(px(400.), px(396.)));

        let copied = list.copy();
        let rows = copied.lines().count();
        assert!(rows > 20, "scrolled past the first rows: {rows}");
        // The pointer may sit within the last row.
        assert!(lines(0..rows).starts_with(&copied), "{copied}");
    }
}

#[gpui_kit::test]
fn a_touch_handle_drags_on_from_an_end_out_of_view(cx: &mut TestAppContext) {
    // `SelectableText` draws no handles.
    for kind in [RowText::Markdown, RowText::MarkdownState] {
        let mut list = Fixture::new(kind, cx);
        // A long press on the first word of row 1, dragged on to row 8.
        let start = point(px(10.), px(50.));
        for (phase, position) in [
            (TouchPhase::Started, start),
            (TouchPhase::Moved, point(px(400.), px(330.))),
            (TouchPhase::Ended, point(px(400.), px(330.))),
        ] {
            list.cx.simulate_event(LongPressEvent {
                phase,
                start_position: start,
                position,
            });
            list.draw();
        }
        assert_eq!(list.copy().lines().count(), 8);
        list.scroll(160.);
        let handles = list
            .cx
            .update(|window, cx| TextSelection::touch_selection(window, cx))
            .expect("the selection keeps its handles");
        assert!(
            !handles.is_edge_visible(SelectionEdge::Start),
            "row 1 is out of view"
        );
        assert!(handles.is_edge_visible(SelectionEdge::End));

        let end = handles.end();
        let knob = point(end.left(), end.bottom() + px(6.));
        list.press(knob);
        list.move_to(knob + point(px(0.), px(80.)));
        list.release(knob + point(px(0.), px(80.)));
        let copied = list.copy();
        assert_eq!(copied.lines().count(), 10, "{copied}");
        // The knob may sit within the last word.
        assert!(lines(1..=10).starts_with(&copied), "{copied}");
    }
}

/// The finger is on the handle, not on the text that the handle reaches.
#[gpui_kit::test]
fn a_touch_handle_dragged_to_a_header_keeps_the_rows(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::MarkdownState] {
        let mut list = Fixture::build(kind, false, true, cx);
        let start = point(px(10.), px(250.));
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            list.cx.simulate_event(LongPressEvent {
                phase,
                start_position: start,
                position: start,
            });
            list.draw();
        }
        let handles = list
            .cx
            .update(|window, cx| TextSelection::touch_selection(window, cx))
            .expect("a long press shows handles");
        let start = handles.start();
        let knob = point(start.left(), start.top() - px(6.));
        let to = knob - point(px(0.), start.top() - px(4.));
        list.press(knob);
        list.move_to(to);
        list.release(to);
        let selected = list.copy();
        assert!(selected.starts_with("Header\nRow 0"), "{selected}");
        for distance in [60., 60., 400., -400., -120.] {
            list.scroll(distance);
            assert_eq!(list.copy(), selected, "after scrolling by {distance}");
        }
    }
}

/// Nothing tells for sure which list text is in that its row clips, so it is
/// not followed out of view.
#[gpui_kit::test]
fn rows_that_clip_their_text_end_the_selection_out_of_view(cx: &mut TestAppContext) {
    for kind in KINDS {
        for uneven in [false, true] {
            let mut list = Fixture::build(kind, uneven, true, cx);
            list.change(|view| view.clipped = true);
            list.select(px(41.), px(330.));
            let selected = list.copy();
            assert!(selected.starts_with("Row 0"), "{selected}");
            list.scroll(20.);
            assert_eq!(list.copy(), selected);
            for distance in [120., 700., -700., -120.] {
                list.scroll(distance);
                assert!(!list.has_selection(), "after scrolling by {distance}");
            }
        }
    }
}

/// The text over the list stays, but says nothing about where the rows went.
#[gpui_kit::test]
fn text_that_does_not_scroll_is_not_mistaken_for_a_row(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.change(|view| view.overlay = true);
        list.select(px(41.), px(330.));
        let selected = lines(1..=8);
        for distance in [160., 600., -600., -160.] {
            list.scroll(distance);
            assert_eq!(list.copy(), selected, "after scrolling by {distance}");
        }
        list.scroll(160.);
        list.scroll_at_once(4000.);
        assert_eq!(list.copy(), COPY_SENTINEL);
    }
}

/// A scroll container that draws all of its rows drops one only when it is
/// removed, in view or not.
#[gpui_kit::test]
fn a_row_removed_out_of_view_of_a_plain_container_ends_the_selection(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.change(|view| {
            view.draws_all = true;
            view.rows = Rc::new((0..30).collect());
        });
        list.select(px(41.), px(330.));
        list.scroll(600.);
        assert_eq!(list.copy(), lines(1..=8));
        list.scroll(-600.);
        list.scroll(800.);
        list.select(px(241.), px(390.));
        assert!(list.copy().ends_with("Row 29: some text to select"));
        list.scroll(-800.);
        list.set_rows((0..29).collect());
        assert!(!list.has_selection());
    }
}

#[gpui_kit::test]
fn scrolling_something_else_leaves_the_rows_out_of_view_alone(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::build(kind, true, false, cx);
        list.change(|view| view.sidebar = true);
        list.select(px(51.), px(330.));
        let selected = list.copy();
        list.scroll(160.);
        for distance in [60., 60., 60., 60., -60., -60., -60., -60., -60.] {
            list.wheel(point(px(540.), px(200.)), distance);
            assert_eq!(list.copy(), selected);
        }
        list.scroll(20.);
        assert_eq!(list.copy(), selected);
        list.scroll(-180.);
        assert_eq!(list.copy(), selected);
    }
}

/// Once a list scrolled rows out, others that go without a scroll may belong
/// between those and the ones in view.
#[gpui_kit::test]
fn rows_pushed_out_never_leave_a_hole(cx: &mut TestAppContext) {
    for kind in KINDS {
        for clipped in [false, true] {
            // Both ends out of view, and the last row in view pushed out.
            let mut list = Fixture::new(kind, cx);
            list.change(|view| view.clipped = clipped);
            list.press(point(px(1.), px(1.)));
            list.move_to(point(px(400.), px(50.)));
            list.scroll(800.);
            list.move_to(point(px(400.), px(390.)));
            list.release(point(px(400.), px(390.)));
            list.scroll(-400.);
            assert_eq!(list.copy() == lines(0..=29), !clipped);
            list.change(|view| view.composer = px(100.));
            let copied = list.copy();
            assert!(
                copied == COPY_SENTINEL || copied == lines(0..=29),
                "{copied}"
            );

            // The application scrolls under a selection from the header.
            for uneven in [false, true] {
                let mut list = Fixture::build(kind, uneven, true, cx);
                list.change(|view| view.clipped = clipped);
                list.select(px(1.), px(330.));
                let selected = list.copy();
                assert!(selected.starts_with("Header"));
                list.scroll(60.);
                assert_eq!(list.copy() == selected, !clipped);
                list.change(|view| match &view.list {
                    Some(list) => list.scroll_by(px(60.)),
                    None => view
                        .uniform
                        .scroll_to_item_strict(3, gpui_kit::ScrollStrategy::Top),
                });
                let copied = list.copy();
                assert!(copied == COPY_SENTINEL || copied == selected, "{copied}");
            }
        }
    }
}

#[gpui_kit::test]
fn a_drag_goes_on_when_a_row_it_never_reached_is_pushed_out(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.press(point(px(1.), px(201.)));
        list.move_to(point(px(400.), px(210.)));
        list.scroll(60.);
        // The last rows in view leave, below the pointer.
        list.change(|view| view.composer = px(100.));
        list.move_to(point(px(400.), px(250.)));
        list.release(point(px(400.), px(250.)));
        assert_eq!(list.copy(), lines(5..=7));
    }
}

/// A container as tall as its rows shrinks along when it loses the last one.
#[gpui_kit::test]
fn the_last_row_removed_ends_the_selection(cx: &mut TestAppContext) {
    for kind in KINDS {
        let mut list = Fixture::new(kind, cx);
        list.change(|view| {
            view.fits_rows = true;
            view.rows = Rc::new((0..5).collect());
        });
        list.select(px(41.), px(190.));
        assert_eq!(list.copy(), lines(1..=4));
        list.set_rows((0..4).collect());
        assert!(!list.has_selection());
    }
}

/// A row may hold text the selection passes beside, which is not highlighted
/// and must not be copied once the row is out of view either.
#[gpui_kit::test]
fn a_row_out_of_view_copies_only_what_it_had_highlighted(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        let mut list = Fixture::page(
            move || {
                uniform_list("rows", 200, move |range, _, _| {
                    let row = |ix: usize| {
                        let column = |name: &'static str| {
                            div().w_1_2().children((0..2usize).map(|line| {
                                div().h(ROW_HEIGHT).child(text(
                                    kind,
                                    (name, line),
                                    format!("{ix}{name}{line}"),
                                ))
                            }))
                        };
                        div()
                            .id(("row", ix))
                            .h(ROW_HEIGHT * 2.)
                            .flex()
                            .child(column("L"))
                            .child(column("R"))
                    };
                    range.map(row).collect::<Vec<_>>()
                })
                .size_full()
                .into_any_element()
            },
            cx,
        );
        // From the second line on the left of row 0 to the first of row 2, and
        // from the second line on the right of row 1 up to the same.
        for (from, to) in [
            (point(px(1.), px(45.)), point(px(290.), px(170.))),
            (point(px(590.), px(130.)), point(px(1.), px(45.))),
        ] {
            list.press(from);
            list.move_to(to);
            list.release(to);
            let (selected, highlights) = (list.copy(), list.highlights());
            assert!(selected.starts_with("0L1\n0R1\n1L0"), "{selected}");
            for distance in [90., 400., -400., -90.] {
                list.scroll(distance);
                assert_eq!(list.copy(), selected, "after scrolling by {distance}");
            }
            assert_eq!(list.highlights(), highlights);
        }
    }
}

/// Two lists that scroll together, as the sides of a diff.
#[gpui_kit::test]
fn rows_of_a_list_beside_stay_out_of_the_selection(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        let handle = UniformListScrollHandle::new();
        let mut lists = Fixture::page(
            move || {
                let side = |name: &'static str| {
                    uniform_list(name, 200, move |range, _, _| {
                        let row = |ix| {
                            div().h(ROW_HEIGHT).child(text(
                                kind,
                                ("row", ix),
                                format!("{name}{ix}"),
                            ))
                        };
                        range.map(row).collect::<Vec<_>>()
                    })
                    .track_scroll(&handle)
                    .w_1_2()
                    .h_full()
                };
                div()
                    .size_full()
                    .flex()
                    .child(side("L"))
                    .child(side("R"))
                    .into_any_element()
            },
            cx,
        );
        let rows = |name: &str, rows: std::ops::RangeInclusive<usize>| {
            rows.map(|ix| format!("{name}{ix}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        // A drag down the left side, held while it scrolls.
        lists.press(point(px(1.), px(41.)));
        lists.move_to(point(px(200.), px(330.)));
        assert_eq!(lists.copy(), rows("L", 1..=8));
        lists.scroll(200.);
        lists.move_to(point(px(200.), px(331.)));
        assert_eq!(lists.copy(), rows("L", 1..=13));
        lists.release(point(px(200.), px(331.)));
        for distance in [600., -600., -200.] {
            lists.scroll(distance);
            assert_eq!(lists.copy(), rows("L", 1..=13), "after {distance}");
        }

        // The same up the right side, where the rows leave by the bottom.
        lists.scroll(800.);
        lists.press(point(px(590.), px(330.)));
        lists.move_to(point(px(301.), px(41.)));
        lists.scroll(-200.);
        lists.move_to(point(px(301.), px(42.)));
        lists.release(point(px(301.), px(42.)));
        assert_eq!(lists.copy(), rows("R", 16..=28));
        lists.scroll(-600.);
        assert_eq!(lists.copy(), rows("R", 16..=28));
        lists.scroll(-200.);

        // Across both.
        lists.press(point(px(1.), px(41.)));
        lists.move_to(point(px(590.), px(130.)));
        lists.release(point(px(590.), px(130.)));
        let selected = lists.copy();
        assert_eq!(
            selected,
            format!("{}\n{}", rows("L", 1..=3), rows("R", 1..=3))
        );
        for distance in [60., 60., 600., -600., -120.] {
            lists.scroll(distance);
            assert_eq!(lists.copy(), selected, "after {distance}");
        }
    }
}

/// Messages that each may start with a line that goes away.
fn messages(kind: RowText, thinking: usize) -> impl Fn(usize) -> AnyElement {
    move |ix| {
        div()
            .id(("message", ix))
            .w_full()
            .when(thinking == ix, |this| {
                this.child(
                    div()
                        .h(px(30.))
                        .child(text(kind, "thinking", "Thinking".into())),
                )
            })
            .child(
                div()
                    .h(ROW_HEIGHT)
                    .child(text(kind, "body", format!("Body {ix}"))),
            )
            .into_any_element()
    }
}

fn bodies(rows: std::ops::RangeInclusive<usize>) -> String {
    rows.map(|ix| format!("Body {ix}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[gpui_kit::test]
fn text_removed_outside_a_virtual_list_leaves_the_rest_selected(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        // At rest, scrolled so that its place is out of view once it is gone,
        // and in a frame that scrolls.
        for (scrolled, scrolls) in [(0., false), (60., false), (30., true)] {
            let thinking = Rc::new(Cell::new(1));
            let shown = thinking.clone();
            let mut page = Fixture::page(
                move || {
                    div()
                        .id("messages")
                        .size_full()
                        .overflow_y_scroll()
                        .children((0..30).map(messages(kind, shown.get())))
                        .into_any_element()
                },
                cx,
            );
            page.select(px(1.), px(185.));
            assert_eq!(
                page.copy(),
                format!("{}\nThinking\n{}", bodies(0..=0), bodies(1..=3))
            );
            page.scroll(scrolled);
            thinking.set(usize::MAX);
            if scrolls {
                page.view.update(&mut page.cx, |_, cx| cx.notify());
                page.scroll_at_once(20.);
            } else {
                page.change(|_| {});
            }
            assert_eq!(page.copy(), bodies(0..=3), "scrolled by {scrolled}");
        }
    }
}

/// The row is still drawn, so the line did not scroll out with it.
#[gpui_kit::test]
fn text_removed_from_a_row_in_view_leaves_the_rest_selected(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        let thinking = Rc::new(Cell::new(6));
        let shown = thinking.clone();
        let state = ListState::new(200, ListAlignment::Top, px(0.));
        let rows = state.clone();
        let mut list = Fixture::page(
            move || {
                let message = messages(kind, shown.get());
                list(rows.clone(), move |ix, _, _| message(ix))
                    .size_full()
                    .into_any_element()
            },
            cx,
        );
        list.select(px(1.), px(385.));
        list.scroll(120.);
        assert_eq!(
            list.copy(),
            format!("{}\nThinking\n{}", bodies(0..=5), bodies(6..=8))
        );
        thinking.set(usize::MAX);
        state.remeasure_items(6..7);
        list.change(|_| {});
        assert_eq!(list.copy(), bodies(0..=8));
        list.scroll(-120.);
        assert_eq!(list.copy(), bodies(0..=8));
    }
}

/// Rows leave by the side, each with lines above and below one another.
#[gpui_kit::test]
fn a_selection_outlives_the_columns_of_a_horizontal_list(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        let handle = VirtualListScrollHandle::new();
        let sizes = Rc::new(vec![size(px(150.), px(400.)); 50]);
        let owner = Rc::new(RefCell::new(None::<Entity<Page>>));
        let page = owner.clone();
        let mut list = Fixture::page(
            move || {
                let Some(page) = page.borrow().clone() else {
                    return div().into_any_element();
                };
                h_virtual_list(page, "columns", sizes.clone(), move |_, range, _, _| {
                    let column = |ix: usize| {
                        div().h_full().children((0..4usize).map(|line| {
                            div().h(ROW_HEIGHT).child(text(
                                kind,
                                ElementId::Name(format!("{ix}-{line}").into()),
                                format!("Column {ix} line {line}"),
                            ))
                        }))
                    };
                    range.map(column).collect::<Vec<_>>()
                })
                .track_scroll(&handle)
                .into_any_element()
            },
            cx,
        );
        *owner.borrow_mut() = Some(list.view.clone());
        list.change(|_| {});
        list.press(point(px(1.), px(5.)));
        list.move_to(point(px(590.), px(130.)));
        list.release(point(px(590.), px(130.)));
        let selected = list.copy();
        assert_eq!(selected.lines().count(), 16, "{selected}");
        for distance in [60., 60., 60., 60., 200., -200., -60., -60., -60., -60.] {
            list.cx.simulate_event(ScrollEvent {
                position: point(px(300.), px(100.)),
                delta: ScrollDelta::Pixels(point(px(-distance), px(0.))),
                ..Default::default()
            });
            list.draw();
            list.draw();
            assert_eq!(list.copy(), selected, "after scrolling by {distance}");
        }
        owner.borrow_mut().take();
    }
}

/// Text beside the list that stays where it is, or scrolls on its own, has
/// other rows level with it after every scroll. What is copied is what is
/// highlighted, until an end of the selection leaves.
#[gpui_kit::test]
fn a_selection_from_text_beside_the_list_does_not_follow_its_rows(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        for scrolls in [false, true] {
            let mut list = Fixture::page(
                move || {
                    let rows = |name: &'static str| {
                        uniform_list(name, 200, move |range, _, _| {
                            let row = |ix| {
                                div().h(ROW_HEIGHT).child(text(
                                    kind,
                                    ("row", ix),
                                    format!("{name}{ix}"),
                                ))
                            };
                            range.map(row).collect::<Vec<_>>()
                        })
                        .w_1_2()
                        .h_full()
                    };
                    let beside = if scrolls {
                        rows("L").into_any_element()
                    } else {
                        div()
                            .w_1_2()
                            .pt(px(80.))
                            .child(text(kind, "label", "Label".into()))
                            .into_any_element()
                    };
                    div()
                        .size_full()
                        .flex()
                        .child(beside)
                        .child(rows("R"))
                        .into_any_element()
                },
                cx,
            );
            list.press(point(px(1.), px(85.)));
            list.move_to(point(px(590.), px(290.)));
            list.release(point(px(590.), px(290.)));
            let selected = list.copy();
            assert!(!selected.contains("R1\n"), "{selected}");
            assert!(selected.ends_with("R2\nR3\nR4\nR5\nR6\nR7"), "{selected}");
            list.scroll(60.);
            let copied = list.copy();
            assert!(
                !copied.contains("R1\n") && copied.ends_with("R7"),
                "{copied}"
            );
            list.scroll(400.);
            assert!(!list.has_selection());
        }
    }
}

/// Rows may be grouped by an element id of their own. Those of the same group
/// that are still in view do not tell why one was dropped.
#[gpui_kit::test]
fn rows_of_a_group_pushed_out_never_leave_a_hole(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        let state = ListState::new(200, ListAlignment::Top, px(100.));
        let rows = state.clone();
        let mut list = Fixture::page(
            move || {
                list(rows.clone(), move |ix, _, _| {
                    div()
                        .id(("group", ix.div_ceil(5)))
                        .h(ROW_HEIGHT)
                        .child(text(kind, ("row", ix), row_text(ix)))
                        .into_any_element()
                })
                .size_full()
                .into_any_element()
            },
            cx,
        );
        list.select(px(1.), px(330.));
        list.scroll(45.);
        assert_eq!(list.copy(), lines(0..=8));
        state.scroll_by(px(80.));
        list.change(|_| {});
        let copied = list.copy();
        assert!(
            copied == COPY_SENTINEL || copied == lines(0..=8),
            "{copied}"
        );
    }
}

/// GPUI's `list` has no element id, so only their viewports tell two apart.
#[gpui_kit::test]
fn rows_of_a_list_below_stay_in_order(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        let states =
            ["A", "B"].map(|name| (name, ListState::new(200, ListAlignment::Top, px(100.))));
        let mut lists = Fixture::page(
            move || {
                div()
                    .size_full()
                    .children(states.clone().map(|(name, state)| {
                        list(state, move |ix, _, _| {
                            div()
                                .h(ROW_HEIGHT)
                                .child(text(kind, (name, ix), format!("{name}{ix}")))
                                .into_any_element()
                        })
                        .h(px(200.))
                        .w_full()
                    }))
                    .into_any_element()
            },
            cx,
        );
        let (above, below) = (point(px(100.), px(100.)), point(px(100.), px(300.)));
        lists.wheel(above, 80.);
        lists.wheel(below, 120.);
        lists.select(px(41.), px(290.));
        let selected = lists.copy();
        assert!(selected.starts_with("A3") && selected.ends_with("B5"));
        for position in [above, below] {
            lists.wheel(position, -80.);
            let copied = lists.copy();
            let rows = |name: &str| {
                copied
                    .lines()
                    .filter_map(|line| line.strip_prefix(name)?.parse().ok())
                    .collect::<Vec<usize>>()
            };
            assert!(rows("A").is_sorted() && rows("B").is_sorted(), "{copied}");
            assert!(copied.rfind('A') < copied.find('B'), "{copied}");
        }

        // Down to the space below the text of B4, which then leaves by the top,
        // and rows of A by the bottom.
        lists.wheel(above, 80.);
        lists.select(px(41.), px(314.));
        let selected = lists.copy();
        lists.wheel(below, 100.);
        lists.wheel(below, 100.);
        lists.wheel(above, -80.);
        let copied = lists.copy();
        for row in selected.lines().filter(|line| line.starts_with('A')) {
            assert!(copied.lines().any(|line| line == row), "{row} of {copied}");
        }
    }
}

/// Text in a pane of its own reaches down past the list, but does not show
/// there.
#[gpui_kit::test]
fn a_selection_from_a_pane_above_keeps_its_rows(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        let mut list = Fixture::page(
            move || {
                let intro = (0..40)
                    .map(|_| "introduction ")
                    .collect::<String>()
                    .repeat(4);
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("intro")
                            .h(px(100.))
                            .flex_none()
                            .overflow_y_scroll()
                            .child(text(kind, "text", intro)),
                    )
                    .child(
                        uniform_list("rows", 200, move |range, _, _| {
                            let row = |ix| {
                                div()
                                    .h(ROW_HEIGHT)
                                    .child(text(kind, ("row", ix), row_text(ix)))
                            };
                            range.map(row).collect::<Vec<_>>()
                        })
                        .flex_1()
                        .w_full(),
                    )
                    .into_any_element()
            },
            cx,
        );
        list.select(px(5.), px(330.));
        for distance in [0., 45., 100., 400., -400., -145.] {
            list.scroll(distance);
            let copied = list.copy();
            let (intro, rows) = copied.split_once('\n').unwrap_or_default();
            assert!(intro.starts_with("introduction"), "{intro}");
            assert_eq!(rows, lines(0..=5), "after scrolling by {distance}");
        }
    }
}

/// Asserts that a list copied the same as a container that draws all of its
/// rows, up to where it gave the selection up.
fn assert_same_until_cleared(in_list: &[String], in_container: &[String], case: &str) {
    let cleared = in_list.iter().rposition(|copy| copy != COPY_SENTINEL);
    let kept = cleared.map_or(0, |last| last + 1);
    assert_eq!(in_list[..kept], in_container[..kept], "{case}");
}

/// The cells of a row may clip their text, each to itself, as in a list of
/// files. A copy never mixes them up.
#[gpui_kit::test]
fn cells_that_clip_their_text_are_never_copied_out_of_order(cx: &mut TestAppContext) {
    fn file(kind: RowText, ix: usize, clips_size: bool) -> AnyElement {
        div()
            .h(px(30.))
            .w_full()
            .flex_none()
            .flex()
            .child(div().flex_1().min_w_0().overflow_hidden().child(text(
                kind,
                ("name", ix),
                format!("name {ix}"),
            )))
            .child(
                div()
                    .w(px(100.))
                    .when(clips_size, |this| this.overflow_hidden())
                    .child(text(kind, ("size", ix), format!("size {ix}"))),
            )
            .into_any_element()
    }

    for kind in [RowText::Markdown, RowText::Plain] {
        for clips_size in [false, true] {
            for uniform in [false, true] {
                for (start, from, to) in [(0., 5., 95.), (240., 65., 185.), (240., 185., 65.)] {
                    let copies = [false, true].map(|draws_all| {
                        let state = ListState::new(60, ListAlignment::Top, px(60.));
                        let row = move |ix| file(kind, ix, clips_size);
                        let mut page = Fixture::page(
                            move || {
                                if draws_all {
                                    div()
                                        .id("all-rows")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .flex()
                                        .flex_col()
                                        .children((0..60).map(row))
                                        .into_any_element()
                                } else if uniform {
                                    uniform_list("files", 60, move |range, _, _| {
                                        range.map(row).collect::<Vec<_>>()
                                    })
                                    .size_full()
                                    .into_any_element()
                                } else {
                                    list(state.clone(), move |ix, _, _| row(ix))
                                        .size_full()
                                        .into_any_element()
                                }
                            },
                            cx,
                        );
                        page.scroll(start);
                        page.press(point(px(1.), px(from)));
                        page.move_to(point(px(590.), px(to)));
                        page.release(point(px(590.), px(to)));
                        let mut copies = vec![page.copy()];
                        for distance in [30., 330., -30., -30., -60., -240., 300., -60.] {
                            page.scroll(distance);
                            copies.push(page.copy());
                        }
                        copies
                    });
                    let [in_list, in_container] = copies;
                    assert!(in_list[0].contains("size"), "{in_list:?}");
                    assert_same_until_cleared(
                        &in_list,
                        &in_container,
                        &format!("{start} {from} {to}, uniform: {uniform}, both: {clips_size}"),
                    );
                }
            }
        }
    }
}

/// Under a title, a list of rows with a name and a size, some of whose names are
/// clipped to their cell.
fn page_of_files(
    kind: RowText,
    uniform: bool,
    is_clipped: fn(usize) -> bool,
    cx: &mut TestAppContext,
) -> Fixture<Page> {
    let state = ListState::new(60, ListAlignment::Top, px(60.));
    let row = move |ix| {
        let name = div()
            .flex_1()
            .min_w_0()
            .when(is_clipped(ix), |this| this.overflow_hidden())
            .child(text(kind, ("name", ix), format!("name {ix}")));
        let size = text(kind, ("size", ix), format!("size {ix}"));
        div()
            .h(px(30.))
            .w_full()
            .flex_none()
            .flex()
            .child(name)
            .child(div().w(px(100.)).child(size))
            .into_any_element()
    };
    Fixture::page(
        move || {
            let rows = if uniform {
                uniform_list("files", 60, move |range, _, _| {
                    range.map(row).collect::<Vec<_>>()
                })
                .size_full()
                .into_any_element()
            } else {
                list(state.clone(), move |ix, _, _| row(ix))
                    .size_full()
                    .into_any_element()
            };
            let title = text(kind, "title", "Title".into());
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().h(px(40.)).flex_none().child(title))
                .child(div().flex_1().min_h_0().w_full().child(rows))
                .into_any_element()
        },
        cx,
    )
}

fn files(rows: impl Iterator<Item = usize>) -> String {
    rows.map(|ix| format!("\nname {ix}\nsize {ix}"))
        .collect::<String>()
}

/// A drag passes rows that clip their text, then goes on to a title. The rows
/// out of view are left out as a whole, not just the text they clip.
#[gpui_kit::test]
fn a_drag_past_rows_that_clip_their_text_leaves_no_hole(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        for uniform in [false, true] {
            for is_clipped in [|_| true, |ix| ix == 1] as [fn(usize) -> bool; 2] {
                let mut page = page_of_files(kind, uniform, is_clipped, cx);
                page.press(point(px(590.), px(200.)));
                page.move_to(point(px(590.), px(230.)));
                page.scroll(60.);
                page.move_to(point(px(1.), px(5.)));
                page.release(point(px(1.), px(5.)));
                assert_eq!(page.copy(), format!("Title{}", files(2..=5)));
                page.scroll(-30.);
                assert_eq!(page.copy(), format!("Title{}", files(1..=5)));
                page.scroll(-30.);
                assert_eq!(page.copy(), format!("Title{}", files(0..=5)));
            }
        }
    }
}

/// A row that clips its text comes back into view next to rows that do not and
/// are still out of view.
#[gpui_kit::test]
fn a_row_that_clips_its_text_returns_after_the_rows_out_of_view(cx: &mut TestAppContext) {
    for kind in [RowText::Markdown, RowText::Plain] {
        for uniform in [false, true] {
            let mut page = page_of_files(kind, uniform, |ix| ix == 12, cx);
            page.scroll(240.);
            page.press(point(px(590.), px(145.)));
            page.move_to(point(px(1.), px(5.)));
            page.release(point(px(1.), px(5.)));
            let selected = page.copy();
            assert_eq!(selected, format!("Title{}", files(8..=11)));
            for distance in [180., -30., -30., -30., -90.] {
                page.scroll(distance);
                assert_eq!(page.copy(), selected, "after scrolling by {distance}");
            }
        }
    }
}

/// A drag that ends in a blank space of a list may end in the text before it, a
/// title over the list. The list then selects what it would if it drew all of
/// its rows, whatever that is after a scroll.
#[gpui_kit::test]
fn a_selection_ending_in_a_blank_space_is_that_of_a_plain_container(cx: &mut TestAppContext) {
    /// Rows with a space above their text.
    fn padded(kind: RowText, ix: usize) -> AnyElement {
        div()
            .h(px(60.))
            .w_full()
            .flex_none()
            .pt(px(20.))
            .child(text(kind, ("row", ix), row_text(ix)))
            .into_any_element()
    }

    /// Messages, one of them long, which ends well before its row does.
    fn message(kind: RowText, ix: usize) -> AnyElement {
        let (height, body) = match ix {
            1 => (px(300.), ["Long"; 5].join("\n\n")),
            _ => (px(60.), row_text(ix)),
        };
        div()
            .h(height)
            .w_full()
            .flex_none()
            .child(text(kind, ("row", ix), body))
            .into_any_element()
    }

    /// Cards that clip their text, with a space around each.
    fn card(kind: RowText, ix: usize) -> AnyElement {
        div()
            .h(px(70.))
            .w_full()
            .flex_none()
            .p(px(5.))
            .child(
                div()
                    .size_full()
                    .overflow_hidden()
                    .child(text(kind, ("row", ix), row_text(ix))),
            )
            .into_any_element()
    }

    /// Rows of which every other one clips its text.
    fn mixed(kind: RowText, ix: usize) -> AnyElement {
        div()
            .h(px(60.))
            .w_full()
            .flex_none()
            .when(ix % 2 == 1, |this| this.overflow_hidden())
            .child(text(kind, ("row", ix), row_text(ix)))
            .into_any_element()
    }

    type Row = fn(RowText, usize) -> AnyElement;
    let page = |row: Row, kind: RowText, draws_all: bool, cx: &mut TestAppContext| {
        let state = ListState::new(40, ListAlignment::Top, px(60.));
        Fixture::page(
            move || {
                let rows = if draws_all {
                    div()
                        .id("all-rows")
                        .size_full()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children((0..40).map(|ix| row(kind, ix)))
                        .into_any_element()
                } else {
                    list(state.clone(), move |ix, _, _| row(kind, ix))
                        .size_full()
                        .into_any_element()
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().h(ROW_HEIGHT).flex_none().child(text(
                        kind,
                        "title",
                        "Title".into(),
                    )))
                    .child(div().flex_1().min_h_0().child(rows))
                    .into_any_element()
            },
            cx,
        )
    };

    // How far the list is scrolled, and where the blank space and the text at
    // the other end are in the window.
    let layouts: [(&str, Row, f32, f32, f32); 6] = [
        ("padded", padded, 120., 50., 245.),
        ("messages", message, 120., 260., 350.),
        ("cards", card, 410., 45., 270.),
        ("cards", card, 415., 42., 265.),
        ("cards", card, 350., 43., 270.),
        // Below the title, over the list.
        ("mixed", mixed, 120., 36., 225.),
    ];
    for kind in [RowText::Markdown, RowText::Plain] {
        for (name, row, scrolled, blank, last) in layouts {
            for down in [false, true] {
                for wheel_in_drag in [false, true] {
                    let copies = [false, true].map(|draws_all| {
                        let mut page = page(row, kind, draws_all, cx);
                        page.scroll(scrolled);
                        let blank = point(px(400.), px(blank));
                        let (from, to) = match down {
                            true => (blank, point(px(6.), px(last))),
                            false => (point(px(6.), px(last)), blank),
                        };
                        page.press(from);
                        page.move_to(to);
                        if wheel_in_drag {
                            page.scroll(-90.);
                            page.scroll(90.);
                        }
                        page.release(to);
                        let mut copies = vec![page.copy()];
                        for distance in [30., 30., 200., 300., -300., -200., -260., 200.] {
                            page.scroll(distance);
                            copies.push(page.copy());
                        }
                        copies
                    });
                    let [in_list, in_container] = copies;
                    let case = format!(
                        "{name} scrolled by {scrolled}, down: {down}, wheel: {wheel_in_drag}"
                    );
                    if matches!(name, "cards" | "mixed") {
                        assert_same_until_cleared(&in_list, &in_container, &case);
                        continue;
                    }
                    assert!(in_list.iter().any(|copy| copy != COPY_SENTINEL));
                    assert_eq!(in_list, in_container, "{case}");
                }
            }
        }
    }
}
