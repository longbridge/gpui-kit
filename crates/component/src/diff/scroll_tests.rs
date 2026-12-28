use gpui::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Pixels,
    Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext, VisualTestContext, Window, div,
    point, px,
};

use super::{
    Diff, DiffAnnotation, DiffEvent, DiffLinePosition, DiffMode, DiffSide, DiffState, ScrollDown,
    ScrollUp, document::fixture,
};

/// Every line changed, so the unified patch is two rows per line.
const LINES: usize = 300;

struct Host {
    state: Entity<DiffState>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(400.))
            .h(px(200.))
            .child(Diff::new(&self.state).size_full())
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

fn long_patch(cx: &mut TestAppContext) -> (Entity<DiffState>, &mut VisualTestContext) {
    cx.update(crate::init);
    let original = (0..LINES)
        .map(|ix| format!("old {ix}\n"))
        .collect::<String>();
    let modified = (0..LINES)
        .map(|ix| format!("new {ix}\n"))
        .collect::<String>();
    let state =
        cx.new(|cx| DiffState::new([fixture::modified("long.txt", &original, &modified)], cx));
    let (_, cx) = cx.add_window_view({
        let state = state.clone();
        move |_, _| Host { state }
    });
    // The body records its size on the first paint and lays out again.
    for _ in 0..3 {
        draw(cx);
    }
    (state, cx)
}

#[gpui::test]
fn the_whole_patch_keeps_its_height_after_the_first_layout(cx: &mut TestAppContext) {
    let (state, cx) = long_patch(cx);
    let (max, viewport) = cx.update(|_, cx| {
        let list = state.read(cx).list();
        (
            list.max_offset_for_scrollbar().y,
            list.viewport_bounds().size.height,
        )
    });
    // Rows past the viewport have not been rendered; without their hinted
    // height the patch would read as barely taller than one screen.
    assert!(
        max > viewport * 10.,
        "max offset {max:?} for a {viewport:?} viewport"
    );
}

#[gpui::test]
fn the_wheel_scrolls_past_the_rows_rendered_so_far(cx: &mut TestAppContext) {
    let (state, cx) = long_patch(cx);
    for _ in 0..50 {
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(120.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
            ..Default::default()
        });
        draw(cx);
    }
    let top = cx.update(|_, cx| state.read(cx).list().logical_scroll_top().item_ix);
    // 2000 px of wheel travel crosses far more than the first screen of rows.
    assert!(top > 40, "scrolled to row {top}");
}

#[gpui::test]
fn a_revealed_line_lands_below_the_pinned_header(cx: &mut TestAppContext) {
    let (state, cx) = long_patch(cx);
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    state.update(cx, |state, cx| state.scroll_to_line(position.clone(), cx));
    for _ in 0..3 {
        draw(cx);
    }
    let (gap, row_height) = cx.update(|_, cx| {
        let state = state.read(cx);
        let row = state.source_row(&position).expect("line has a row");
        let list = state.list();
        let bounds = list.bounds_for_item(row).expect("target row is rendered");
        (
            bounds.top() - list.viewport_bounds().top(),
            bounds.size.height,
        )
    });
    // Flush to the top the line would sit under the pinned header overlay.
    assert!(
        gap >= row_height,
        "line {gap:?} below the viewport top, rows {row_height:?} tall"
    );
}

/// A tall note under line 149 and one of the usual kind under line 150.
struct AnnotatedHost {
    state: Entity<DiffState>,
    soft_wrap: bool,
}

impl Render for AnnotatedHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let note = |id: &'static str, line| {
            DiffAnnotation::line(
                id,
                DiffLinePosition::new("long.txt", DiffSide::Modified, line),
            )
        };
        div().w(px(400.)).h(px(200.)).child(
            Diff::new(&self.state)
                .size_full()
                .soft_wrap(self.soft_wrap)
                .annotations([note("tall", 149), note("short", 150)])
                .render_annotation(|annotation, _, _| {
                    let height = if *annotation.id() == "tall".into() {
                        px(1500.)
                    } else {
                        px(40.)
                    };
                    div().h(height).into_any_element()
                }),
        )
    }
}

fn annotated_patch(
    cx: &mut TestAppContext,
) -> (
    Entity<DiffState>,
    Entity<AnnotatedHost>,
    &mut VisualTestContext,
) {
    cx.update(crate::init);
    let text = |word: &str| {
        (0..LINES)
            .map(|ix| format!("{word} {ix}\n"))
            .collect::<String>()
    };
    let file = fixture::modified("long.txt", &text("old"), &text("new"));
    let state = cx.new(|cx| DiffState::new([file], cx));
    let (host, cx) = cx.add_window_view({
        let state = state.clone();
        move |_, _| AnnotatedHost {
            state,
            soft_wrap: false,
        }
    });
    for _ in 0..3 {
        draw(cx);
    }
    (state, host, cx)
}

/// Draws three frames, in each of which line 150 and its annotation are in
/// view, at one place clear of the pinned header.
fn assert_line_stays_clear(state: &Entity<DiffState>, cx: &mut VisualTestContext) {
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    let mut places = Vec::new();
    for _ in 0..3 {
        draw(cx);
        places.push(cx.update(|_, cx| {
            let state = state.read(cx);
            let row = state.source_row(&position).expect("line has a row");
            let list = state.list();
            let viewport = list.viewport_bounds();
            let bounds = list.bounds_for_item(row).expect("target row is rendered");
            assert!(bounds.size.height > px(40.), "{bounds:?}");
            assert!(bounds.bottom() <= viewport.bottom(), "{bounds:?}");
            bounds.top() - viewport.top()
        }));
    }
    let bar = cx.update(|_, cx| {
        let state = state.read(cx);
        // No space is left above the first row shown.
        assert!(state.list().logical_scroll_top().offset_in_item >= px(0.));
        state.pinned_bar_height().expect("the header is pinned")
    });
    assert!(places[0] >= bar, "{places:?} under {bar:?}");
    assert!(
        places
            .iter()
            .all(|place| (*place - places[0]).abs() < px(1.)),
        "{places:?}"
    );
}

#[gpui::test]
fn a_line_is_revealed_below_a_tall_annotation_not_drawn_yet(cx: &mut TestAppContext) {
    let (state, _, cx) = annotated_patch(cx);
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    state.update(cx, |state, cx| state.scroll_to_line(position, cx));
    assert_line_stays_clear(&state, cx);
}

/// An app can open a diff at a line: it asks for the line before the diff has
/// drawn, so before it has a width to lay the rows out at.
#[gpui::test]
fn a_line_revealed_before_the_first_frame_lands_below_the_pinned_header(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let text = |word: &str| {
        (0..LINES)
            .map(|ix| format!("{word} {ix}\n"))
            .collect::<String>()
    };
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    for mode in [DiffMode::Unified, DiffMode::Split] {
        for soft_wrap in [false, true] {
            let file = fixture::modified("long.txt", &text("old"), &text("new"));
            let state = cx.new(|cx| {
                let mut state = DiffState::new([file], cx);
                state.set_mode(mode, cx);
                state.scroll_to_line(position.clone(), cx);
                state
            });
            let (_, cx) = cx.add_window_view({
                let state = state.clone();
                move |_, _| AnnotatedHost { state, soft_wrap }
            });
            // This one gives the diff its width.
            draw(cx);
            assert_line_stays_clear(&state, cx);
            let (gap, bar) = cx.update(|_, cx| {
                let state = state.read(cx);
                let row = state.source_row(&position).expect("line has a row");
                let list = state.list();
                let bounds = list.bounds_for_item(row).expect("target row is rendered");
                (
                    bounds.top() - list.viewport_bounds().top(),
                    state.pinned_bar_height().expect("the header is pinned"),
                )
            });
            assert!(
                (gap - bar).abs() < px(1.),
                "{mode:?}, soft wrap {soft_wrap}: line at {gap:?} under a {bar:?} header"
            );
        }
    }
}

/// The first frame moves a line near the end of the patch down to its place in
/// the last screen; the line must still be the one the next frame lowers.
#[gpui::test]
fn a_line_revealed_before_the_first_frame_lands_where_a_later_reveal_puts_it(
    cx: &mut TestAppContext,
) {
    cx.update(crate::init);
    let text = |word: &str, lines: usize| {
        (0..lines)
            .map(|ix| format!("{word} {ix}\n"))
            .collect::<String>()
    };
    // The short patches fit in the viewport, or nearly.
    for (lines, line) in [
        (LINES, 1),
        (LINES, 3),
        (LINES, 296),
        (LINES, 299),
        (LINES, 300),
        (3, 3),
        (4, 4),
        (8, 8),
    ] {
        let position = DiffLinePosition::new("long.txt", DiffSide::Modified, line);
        for mode in [DiffMode::Unified, DiffMode::Split] {
            for soft_wrap in [false, true] {
                let mut place = |before_first_frame: bool| {
                    let file =
                        fixture::modified("long.txt", &text("old", lines), &text("new", lines));
                    let state = cx.new(|cx| {
                        let mut state = DiffState::new([file], cx);
                        state.set_mode(mode, cx);
                        if before_first_frame {
                            state.scroll_to_line(position.clone(), cx);
                        }
                        state
                    });
                    let (_, cx) = cx.add_window_view({
                        let state = state.clone();
                        move |_, _| AnnotatedHost { state, soft_wrap }
                    });
                    for _ in 0..4 {
                        draw(cx);
                    }
                    // The first of these pins the header, whose painted height
                    // the second one uses.
                    for _ in 0..if before_first_frame { 0 } else { 2 } {
                        state.update(cx, |state, cx| state.scroll_to_line(position.clone(), cx));
                        for _ in 0..4 {
                            draw(cx);
                        }
                    }
                    cx.update(|_, cx| {
                        let state = state.read(cx);
                        let row = state.source_row(&position).expect("line has a row");
                        let list = state.list();
                        let bounds = list.bounds_for_item(row).expect("target row is rendered");
                        let viewport = list.viewport_bounds();
                        assert!(bounds.bottom() <= viewport.bottom() + px(1.), "{bounds:?}");
                        bounds.top() - viewport.top()
                    })
                };
                let (opened, later) = (place(true), place(false));
                assert!(
                    (opened - later).abs() < px(1.),
                    "line {line} of {lines}, {mode:?}, soft wrap {soft_wrap}: \
                     {opened:?}, not {later:?}"
                );
            }
        }
    }
}

#[gpui::test]
fn a_revealed_line_stays_clear_when_the_layout_changes_with_it(cx: &mut TestAppContext) {
    let (state, host, cx) = annotated_patch(cx);
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    // Again, now that the rows around the line are measured.
    for soft_wrap in [false, true] {
        host.update(cx, |host, cx| {
            state.update(cx, |state, cx| state.scroll_to_line(position.clone(), cx));
            host.soft_wrap = soft_wrap;
            cx.notify();
        });
        assert_line_stays_clear(&state, cx);
    }
}

#[gpui::test]
fn a_revealed_line_stays_clear_when_the_rows_change_with_it(cx: &mut TestAppContext) {
    let (state, _, cx) = annotated_patch(cx);
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    for mode in [DiffMode::Split, DiffMode::Unified] {
        state.update(cx, |state, cx| {
            state.scroll_to_line(position.clone(), cx);
            state.set_mode(mode, cx);
        });
        assert_line_stays_clear(&state, cx);
    }
}

/// Where the viewport top is, in the whole patch.
fn scrolled(state: &Entity<DiffState>, cx: &mut VisualTestContext) -> Pixels {
    cx.update(|_, cx| -state.read(cx).list().scroll_px_offset_for_scrollbar().y)
}

/// An app's key handler can reveal a line and let the key go on to the diff,
/// which then scrolls before the next frame.
#[gpui::test]
fn a_scroll_right_after_revealing_a_line_goes_on_from_it(cx: &mut TestAppContext) {
    let (state, _, cx) = annotated_patch(cx);
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    cx.update(|window, cx| {
        let focus = state.focus_handle(cx);
        window.focus(&focus, cx);
    });
    // The first reveal pins a header, whose measured height the next ones use.
    state.update(cx, |state, cx| state.scroll_to_line(position.clone(), cx));
    for _ in 0..3 {
        draw(cx);
    }
    let step = cx.update(|window, _| window.rem_size() * 1.5);
    let scrolls: [(Box<dyn gpui::Action>, Pixels); 2] =
        [(Box::new(ScrollDown), step), (Box::new(ScrollUp), -step)];
    for (action, distance) in scrolls {
        state.update(cx, |state, cx| state.scroll_to_line(position.clone(), cx));
        for _ in 0..3 {
            draw(cx);
        }
        let revealed = scrolled(&state, cx);
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.scroll_to_line(position.clone(), cx));
            window.dispatch_action(action, cx);
        });
        for _ in 0..3 {
            draw(cx);
        }
        let moved = scrolled(&state, cx) - revealed;
        assert!(
            (moved - distance).abs() < px(1.),
            "{moved:?}, not {distance:?}"
        );
    }
}

#[gpui::test]
fn a_place_scrolled_to_after_a_line_is_exact(cx: &mut TestAppContext) {
    let (state, _, cx) = annotated_patch(cx);
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    state.update(cx, |state, cx| {
        state.scroll_to_line(position, cx);
        state.scroll_to_file("long.txt", cx);
    });
    for _ in 0..3 {
        draw(cx);
        assert_eq!(scrolled(&state, cx), px(0.));
    }
}

#[gpui::test]
fn the_top_visible_line_skips_the_rows_without_the_side(cx: &mut TestAppContext) {
    let (state, cx) = long_patch(cx);
    // Every pair changed, so the rows are the file header, all 300
    // deletions, then all 300 additions.
    let line =
        |cx: &mut VisualTestContext, side| cx.update(|_, cx| state.read(cx).top_visible_line(side));
    // At rest the viewport holds the file header and the first deletions:
    // the original side reads its first line (the header row is skipped),
    // and the modified side has no row on screen and none above.
    assert_eq!(
        line(cx, DiffSide::Original),
        Some(DiffLinePosition::new("long.txt", DiffSide::Original, 1)),
    );
    assert_eq!(line(cx, DiffSide::Modified), None);

    // Into the additions: the modified side reads around the revealed
    // line (the pinned header lifts it a row or two), and the original
    // side, with no row on screen, reads the last deletion above.
    let position = DiffLinePosition::new("long.txt", DiffSide::Modified, 150);
    state.update(cx, |state, cx| state.scroll_to_line(position, cx));
    for _ in 0..3 {
        draw(cx);
    }
    let modified = line(cx, DiffSide::Modified).expect("the revealed line is visible");
    assert!(
        (146..=150).contains(&modified.line()),
        "top modified line {}",
        modified.line()
    );
    assert_eq!(
        line(cx, DiffSide::Original),
        Some(DiffLinePosition::new("long.txt", DiffSide::Original, 300)),
    );
}

#[gpui::test]
fn a_wheel_scroll_emits_scrolled(cx: &mut TestAppContext) {
    let (state, cx) = long_patch(cx);
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = events.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&state, move |_, event: &DiffEvent, _| {
            record.borrow_mut().push(event.clone());
        })
    });
    for _ in 0..50 {
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(120.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
            ..Default::default()
        });
        draw(cx);
    }
    let scrolled = events
        .borrow()
        .iter()
        .filter(|event| matches!(event, DiffEvent::Scrolled))
        .count();
    assert_eq!(scrolled, 50, "one Scrolled event per wheel scroll");
    // The event carries no payload; the observer reads the viewport
    // itself, which the wheel has moved.
    let top = cx.update(|_, cx| {
        state
            .read(cx)
            .top_visible_line(DiffSide::Original)
            .expect("a deletion row is visible")
    });
    assert!(top.line() > 40, "top original line {}", top.line());
}

/// Wraps its lines, so rows are taller than the height the list estimates.
struct WrappedHost {
    state: Entity<DiffState>,
}

impl Render for WrappedHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(400.))
            .h(px(200.))
            .child(Diff::new(&self.state).soft_wrap(true).size_full())
    }
}

#[gpui::test]
fn a_mode_switch_at_the_top_keeps_the_file_header_in_view(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let line = |prefix: &str, ix: usize| {
        format!(
            "{prefix} {ix} {}\n",
            "a long line that wraps in the column ".repeat(3)
        )
    };
    let original = (0..40).map(|ix| line("old", ix)).collect::<String>();
    let modified = (0..40).map(|ix| line("new", ix)).collect::<String>();
    let state =
        cx.new(|cx| DiffState::new([fixture::modified("long.txt", &original, &modified)], cx));
    let (_, cx) = cx.add_window_view({
        let state = state.clone();
        move |_, _| WrappedHost { state }
    });
    for _ in 0..3 {
        draw(cx);
    }
    let top =
        |cx: &mut VisualTestContext| cx.update(|_, cx| state.read(cx).list().logical_scroll_top());
    assert_eq!(top(cx).item_ix, 0, "starts at the file header");

    state.update(cx, |state, cx| state.set_mode(super::DiffMode::Split, cx));
    for _ in 0..3 {
        draw(cx);
    }
    let after = top(cx);
    assert_eq!(
        (after.item_ix, after.offset_in_item),
        (0, px(0.)),
        "the file header stays in view"
    );
}

#[cfg(feature = "test-support")]
fn lefts(cx: &mut VisualTestContext, id: gpui::ElementId) -> Vec<gpui::Pixels> {
    cx.update(|window, _| {
        gpui_base::test_support::find_all(window, &[], &id)
            .into_iter()
            .map(|element| element.bounds().left())
            .collect()
    })
}

#[cfg(feature = "test-support")]
#[gpui::test]
fn split_columns_keep_half_the_viewport_beside_a_long_line(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let original = format!("{}\nshared\n", "long ".repeat(200));
    let modified = "short\nshared\n";
    let state = cx.new(|cx| {
        let mut state = DiffState::new([fixture::modified("long.txt", &original, modified)], cx);
        state.set_mode(super::DiffMode::Split, cx);
        state
    });
    let (_, cx) = cx.add_window_view({
        let state = state.clone();
        move |_, _| Host { state }
    });
    for _ in 0..3 {
        draw(cx);
    }
    let gutters = || gpui::ElementId::from(("line", 0usize));
    let sources = || gpui::ElementId::from("source");
    let gutters_before = lefts(cx, gutters());
    let before = lefts(cx, sources());
    assert_eq!(gutters_before.len(), 2, "one gutter per side");
    assert_eq!(before.len(), 4, "two sides of two lines");
    assert!(
        before.iter().all(|left| *left < px(400.)),
        "both columns start inside the 400px viewport: {before:?}"
    );

    cx.simulate_event(ScrollEvent {
        position: point(px(100.), px(60.)),
        delta: ScrollDelta::Pixels(point(px(-200.), px(0.))),
        ..Default::default()
    });
    for _ in 0..2 {
        draw(cx);
    }
    let offset = cx.update(|_, cx| state.read(cx).horizontal_scroll().offset().x);
    assert!(offset < px(0.), "the long line scrolls: {offset:?}");
    assert_eq!(
        lefts(cx, gutters()),
        gutters_before,
        "the columns stay in place"
    );
    let after = lefts(cx, sources());
    assert!(
        after
            .iter()
            .zip(&before)
            .all(|(after, before)| after < before),
        "the code of both columns scrolls: {before:?} -> {after:?}"
    );
}

#[cfg(feature = "test-support")]
#[gpui::test]
fn file_headers_stay_in_the_viewport_under_horizontal_scrolling(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let original = format!("{}\nshared\n", "long ".repeat(200));
    let modified = "short\nshared\n";
    for mode in [super::DiffMode::Unified, super::DiffMode::Split] {
        let state = cx.new(|cx| {
            let mut state =
                DiffState::new([fixture::modified("long.txt", &original, modified)], cx);
            state.set_mode(mode, cx);
            state
        });
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| Host { state }
        });
        for _ in 0..3 {
            draw(cx);
        }
        let header = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                gpui_base::test_support::find(window, &[], &"file-header".into())
                    .expect("the file header is rendered")
                    .bounds()
            })
        };
        let before = header(cx);
        assert!(
            before.left() >= px(0.) && before.right() <= px(400.),
            "{mode:?}: the header fits the 400px viewport: {before:?}"
        );

        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(60.)),
            delta: ScrollDelta::Pixels(point(px(-200.), px(0.))),
            ..Default::default()
        });
        for _ in 0..2 {
            draw(cx);
        }
        let offset = cx.update(|_, cx| state.read(cx).horizontal_scroll().offset().x);
        assert!(
            offset < px(0.),
            "{mode:?}: the long line scrolls: {offset:?}"
        );
        assert_eq!(header(cx), before, "{mode:?}: the header stays in place");
    }
}

#[test]
fn pinned_file_follows_the_viewport_top() {
    use gpui::ListOffset;

    use super::state::DisplayRow;
    let code = |file| DisplayRow::Code {
        file,
        original: Some(0),
        modified: Some(0),
        changed: false,
    };
    let rows = [
        DisplayRow::File(0),
        code(0),
        code(0),
        DisplayRow::File(1),
        code(1),
    ];
    let headers = [0, 3];
    let at = |item_ix, offset: f32| ListOffset {
        item_ix,
        offset_in_item: px(offset),
    };
    // The list at rest shows file 0's own header row; nothing is pinned.
    assert_eq!(super::pinned_file(&rows, &headers, at(0, 0.)), None);
    // Any scroll into the file carries its header out; the pin takes over.
    assert_eq!(super::pinned_file(&rows, &headers, at(0, 4.)), Some(0));
    assert_eq!(super::pinned_file(&rows, &headers, at(2, 0.)), Some(0));
    // The moment the next header reaches the top it stands inline, unpinned.
    assert_eq!(super::pinned_file(&rows, &headers, at(3, 0.)), None);
    assert_eq!(super::pinned_file(&rows, &headers, at(3, 2.)), Some(1));
    // A stale offset past the rows pins nothing.
    assert_eq!(super::pinned_file(&rows, &headers, at(9, 0.)), None);
}

#[gpui::test]
fn collapsing_the_scrolled_file_shows_its_header(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let text = |tag: &str| {
        (0..LINES)
            .map(|ix| format!("{tag} {ix}\n"))
            .collect::<String>()
    };
    let state = cx.new(|cx| {
        DiffState::new(
            [
                fixture::modified("first.txt", &text("old"), &text("new")),
                fixture::modified("second.txt", &text("older"), &text("newer")),
            ],
            cx,
        )
    });
    let (_, cx) = cx.add_window_view({
        let state = state.clone();
        move |_, _| Host { state }
    });
    for _ in 0..3 {
        draw(cx);
    }
    let position = DiffLinePosition::new("first.txt", DiffSide::Modified, 150);
    state.update(cx, |state, cx| state.scroll_to_line(position, cx));
    draw(cx);
    // Collapsing from deep inside the file, where only the pinned bar shows
    // its header, must not strand the viewport on the next file.
    state.update(cx, |state, cx| state.toggle_file_collapsed(0, cx));
    draw(cx);
    let (top, header) = cx.update(|_, cx| {
        let state = state.read(cx);
        (
            state.list().logical_scroll_top().item_ix,
            state.header_rows()[0],
        )
    });
    assert_eq!(top, header, "the collapsed file's header tops the viewport");
}

/// A split diff whose horizontal scrollbar always shows.
struct AlwaysHost {
    state: Entity<DiffState>,
}

impl Render for AlwaysHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(400.)).h(px(200.)).child(
            Diff::new(&self.state)
                .horizontal_scrollbar_mode(crate::scroll::ScrollbarMode::Always)
                .size_full(),
        )
    }
}

#[gpui::test]
fn an_always_shown_split_scrollbar_takes_a_press_without_a_hover(cx: &mut TestAppContext) {
    cx.update(crate::init);
    // Three lines that overflow their columns.
    let wide = |tag: &str, ix: usize| format!("{tag} {ix} {}\n", "x".repeat(200));
    let original = (0..3).map(|ix| wide("old", ix)).collect::<String>();
    let modified = (0..3).map(|ix| wide("new", ix)).collect::<String>();
    let state = cx.new(|cx| {
        let mut state = DiffState::new([fixture::modified("wide.txt", &original, &modified)], cx);
        state.set_mode(super::DiffMode::Split, cx);
        state
    });
    let (_, cx) = cx.add_window_view({
        let state = state.clone();
        move |_, _| AlwaysHost { state }
    });
    for _ in 0..3 {
        draw(cx);
    }
    // No hover first: an always-shown scrollbar takes the press on its track,
    // near the right end, and moves the code there.
    cx.simulate_click(point(px(380.), px(195.)), Default::default());
    draw(cx);
    let offset = cx.update(|_, cx| state.read(cx).horizontal_scroll().offset().x);
    assert!(offset < px(0.), "offset {offset:?}");
}

struct StyledHost {
    state: Entity<DiffState>,
}

impl Render for StyledHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(400.)).h(px(200.)).child(
            Diff::new(&self.state)
                .size_full()
                .font_family("Prose Sans")
                .text_size(px(30.)),
        )
    }
}

fn first_row_height(state: &Entity<DiffState>, cx: &mut VisualTestContext) -> gpui::Pixels {
    cx.update(|_, cx| {
        let list = state.read(cx).list();
        list.bounds_for_item(1)
            .expect("row is rendered")
            .size
            .height
    })
}

#[gpui::test]
fn text_size_and_font_family_replace_the_theme_monospace_font(cx: &mut TestAppContext) {
    let (default_state, cx) = long_patch(cx);
    let default_height = first_row_height(&default_state, cx);
    let theme_size = cx.update(|window, cx| {
        window.rem_size() * (f32::from(crate::ActiveTheme::theme(cx).mono_font_size) / 16.)
    });
    // Without a refinement the rows keep the theme's monospace metrics.
    // Row heights snap to whole pixels.
    assert!(
        (default_height - theme_size * 1.6).abs() < px(1.),
        "{default_height:?}"
    );

    let original = "old line\n".repeat(20);
    let modified = "new line\n".repeat(20);
    let state =
        cx.new(|cx| DiffState::new([fixture::modified("prose.md", &original, &modified)], cx));
    let (_, cx) = cx.add_window_view({
        let state = state.clone();
        move |_, _| StyledHost { state }
    });
    for _ in 0..3 {
        draw(cx);
    }
    let height = first_row_height(&state, cx);
    assert!((height - px(48.)).abs() < px(1.), "{height:?}");
}
