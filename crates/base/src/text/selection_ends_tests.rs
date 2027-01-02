//! What a copy takes of the blocks a selection starts and ends in, in a view
//! that scrolls itself and so lays out only the blocks on screen.

use gpui::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollDelta,
    ScrollEvent, Styled as _, TestAppContext, VisualTestContext, Window, div, point,
    prelude::FluentBuilder as _, px,
};

use super::{SelectionFormat, TextView, TextViewState};
use crate::TextSelection;

struct Root {
    view: Entity<TextViewState>,
    width: Pixels,
    scrollable: bool,
    format: SelectionFormat,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(self.width)
            .when(self.scrollable, |el| el.h(px(200.)))
            .child(crate::TextSelectionLayer)
            .child(
                TextView::new(&self.view)
                    .selectable(true)
                    .scrollable(self.scrollable)
                    .selection_format(self.format),
            )
    }
}

fn setup<'a>(
    markdown: &str,
    scrollable: bool,
    format: SelectionFormat,
    cx: &'a mut TestAppContext,
) -> (Entity<TextViewState>, &'a mut VisualTestContext) {
    cx.update(crate::init);
    let (root, cx) = cx.add_window_view(|_, cx| Root {
        view: cx.new(|cx| TextViewState::markdown(markdown, cx)),
        width: px(400.),
        scrollable,
        format,
    });
    cx.run_until_parked();
    draw(cx);
    (root.read_with(cx, |root, _| root.view.clone()), cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn set_width(width: f32, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let root = window.root::<Root>().flatten().unwrap();
        root.update(cx, |root, cx| {
            root.width = px(width);
            cx.notify();
        });
    });
    draw(cx);
}

/// The left edge of the character at `index` of the painted `text`.
fn before(
    text: &str,
    index: usize,
    view: &Entity<TextViewState>,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    let inside = view.read_with(cx, |view, _| {
        view.selection_adapter.text_position(text, index)
    });
    inside - point(px(1.), px(0.))
}

fn press(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
}

fn drag(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseMoveEvent {
        position,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
}

fn release(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
}

fn shift_click(position: Point<Pixels>, cx: &mut VisualTestContext) {
    let modifiers = Modifiers::shift();
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers,
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers,
        button: MouseButton::Left,
        click_count: 1,
    });
}

fn wheel(y: f32, view: &Entity<TextViewState>, cx: &mut VisualTestContext) {
    let position = view.read_with(cx, |view, _| view.bounds().center());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(y))),
        ..Default::default()
    });
    draw(cx);
}

/// What a copy takes, the same before and after the selection has painted.
#[track_caller]
fn copied(cx: &mut VisualTestContext) -> String {
    let unpainted = cx.update(TextSelection::selected_text);
    draw(cx);
    let text = cx.update(TextSelection::selected_text);
    assert_eq!(unpainted, text, "before and after a paint");
    text.trim_end().to_string()
}

fn rows(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|ix| format!("row{ix} words")).collect()
}

/// The selection ends before the first character of a block, or starts after
/// the last one of it: as on screen, and as in a view that does not scroll,
/// nothing of the block is copied. Nor is it once the block is out of view.
/// A selection that starts in a table cell stays in that cell.
#[gpui::test]
fn a_block_that_the_selection_takes_nothing_of_is_left_out(cx: &mut TestAppContext) {
    for (block, first, last) in [
        ("some text", "some text", "some text"),
        ("# Title", "Title", "Title"),
        ("- one\n- two", "one", "two"),
        ("> quote", "quote", "quote"),
        ("```\ncode\n```", "code", "code"),
        ("| a | b |\n| --- | --- |\n| c | d |", "a", "d"),
    ] {
        let tail = rows(0..30).join("\n\n");
        let markdown = format!("above words\n\n{block}\n\nbelow words\n\n{tail}");
        for format in [
            SelectionFormat::Plain,
            SelectionFormat::Source,
            SelectionFormat::SourceAcrossStyles,
        ] {
            for scrollable in [true, false] {
                let case = format!("{block:?}, {format:?}, scrollable: {scrollable}");
                let (view, cx) = setup(&markdown, scrollable, format, cx);
                let after_last = before(last, last.len(), &view, cx) - point(px(1.), px(0.));
                let in_cell = block.starts_with('|').then_some("");
                let above = before("above words", 6, &view, cx);
                let first = before(first, 0, &view, cx);
                let below = before("below words", 5, &view, cx);
                for (start, end, text) in [
                    (above, first, "words"),
                    (first, above, in_cell.unwrap_or("words")),
                    (below, after_last, "below"),
                    (after_last, below, in_cell.unwrap_or("below")),
                ] {
                    press(start, cx);
                    drag(end, cx);
                    assert_eq!(copied(cx), text, "{case}");
                    release(end, cx);
                    if scrollable {
                        wheel(-600., &view, cx);
                        assert_eq!(copied(cx), text, "{case}, out of view");
                        wheel(600., &view, cx);
                    }
                }
            }
        }
    }
}

/// The blocks between two such ends are copied, also when none of them was
/// ever on screen.
#[gpui::test]
fn blocks_between_two_ends_that_take_nothing_are_copied(cx: &mut TestAppContext) {
    let (view, cx) = setup(&rows(0..60).join("\n\n"), true, SelectionFormat::Plain, cx);
    let start = before("row1 words", 10, &view, cx) - point(px(1.), px(0.));
    press(start, cx);
    release(start, cx);
    wheel(-1000., &view, cx);
    let end = view.read_with(cx, |view, _| view.selection_adapter.first_text_position(0));
    shift_click(end, cx);
    let text = copied(cx);
    let last = text.lines().count() + 1;
    assert!(last > 10, "{text:?}");
    assert_eq!(text, rows(2..last + 1).join("\n"));
}

/// How much of the block it starts in the selection takes depends on where it
/// ends, and goes on doing so after that block has scrolled out of view.
#[gpui::test]
fn the_block_a_selection_starts_in_follows_it_out_of_view(cx: &mut TestAppContext) {
    let all = rows(0..40);
    let (view, cx) = setup(&all.join("\n\n"), true, SelectionFormat::Plain, cx);
    // Scrolls at once, after a move in the same word, and after one past it.
    for moves in [None, Some((20, 7)), Some((21, 3)), Some((19, 3))] {
        for held in [true, false] {
            let case = format!("moves: {moves:?}, held: {held}");
            wheel(5000., &view, cx);
            let row = before(&all[1], 0, &view, cx).y - before(&all[0], 0, &view, cx).y;
            let scroll = |rows: f32, cx: &mut VisualTestContext| {
                wheel(-rows * f32::from(row), &view, cx);
            };
            scroll(18., cx);
            let start = before(&all[20], 6, &view, cx);
            press(start, cx);
            if let Some((row, index)) = moves {
                let position = before(&all[row], index, &view, cx);
                drag(position, cx);
            }
            if !held {
                release(start, cx);
            }
            let extend = |position, cx: &mut VisualTestContext| {
                if held {
                    drag(position, cx);
                } else {
                    shift_click(position, cx);
                }
            };

            // Out at the top, and then at the bottom without showing between.
            scroll(10., cx);
            let end = before(&all[30], 5, &view, cx);
            extend(end, cx);
            let below = format!("words\n{}\nrow30", all[21..30].join("\n"));
            assert_eq!(copied(cx), below, "{case}");
            scroll(-17., cx);
            let end = before(&all[12], 6, &view, cx);
            extend(end, cx);
            let above = format!("words\n{}\nrow20", all[13..20].join("\n"));
            assert_eq!(copied(cx), above, "{case}");
            release(end, cx);
        }
    }
}

/// Text that arrives while a block is out of view does not change what is
/// selected of it, and a new text takes nothing of the old one.
#[gpui::test]
fn a_block_out_of_view_keeps_its_end_while_text_arrives(cx: &mut TestAppContext) {
    let all = rows(0..40);
    let (view, cx) = setup(&all.join("\n\n"), true, SelectionFormat::Plain, cx);
    // The first text to arrive replaces the blocks that were there.
    view.update(cx, |view, cx| view.push_str("\n\nmore", cx));
    cx.run_until_parked();
    draw(cx);
    let start = before(&all[0], 5, &view, cx);
    press(start, cx);
    wheel(-400., &view, cx);
    let text = format!("words\n{}\nrow12", all[1..12].join("\n"));
    let end = before(&all[12], 5, &view, cx);
    drag(end, cx);
    assert_eq!(copied(cx), text);
    view.update(cx, |view, cx| view.push_str("\n\nand more", cx));
    cx.run_until_parked();
    assert_eq!(copied(cx), text);
    release(end, cx);

    view.update(cx, |view, cx| view.set_text("other\n\ntext", cx));
    cx.run_until_parked();
    assert_eq!(copied(cx), "");
}

/// A selection stays as it is when its text is laid out anew, by a new width
/// or new metrics, whether the block it starts in leaves the view after that
/// or has left it before.
#[gpui::test]
fn a_block_that_was_laid_out_anew_keeps_its_end_out_of_view(cx: &mut TestAppContext) {
    let first = "first words ".repeat(8);
    let first = first.trim_end();
    let all = rows(0..40);
    let markdown = format!("{first}\n\n{}", all.join("\n\n"));
    let (view, cx) = setup(&markdown, true, SelectionFormat::Plain, cx);
    for width in [None, Some(250.), Some(800.)] {
        for out_before in [false, true] {
            for shift in [false, true] {
                let case = format!("width: {width:?}, out before: {out_before}, shift: {shift}");
                set_width(400., cx);
                wheel(5000., &view, cx);
                let start = before(first, 54, &view, cx);
                press(start, cx);
                let end = before(&all[1], 4, &view, cx);
                drag(end, cx);
                release(end, cx);
                let text = |last: usize| {
                    let rows = all[..last].join("\n");
                    format!("{}\n{rows}\nrow{last}", &first[54..])
                };
                assert_eq!(copied(cx), text(1), "{case}");
                if out_before {
                    wheel(-400., &view, cx);
                }
                match width {
                    Some(width) => set_width(width, cx),
                    None => view.update(cx, |view, cx| view.invalidate_inline_layout(cx)),
                }
                assert_eq!(copied(cx), text(1), "{case}, laid out anew");
                wheel(if out_before { -50. } else { -450. }, &view, cx);
                assert_eq!(copied(cx), text(1), "{case}, out of view");
                if shift {
                    let end = before(&all[12], 5, &view, cx);
                    shift_click(end, cx);
                    let extended = copied(cx);
                    if width.is_some() && !out_before {
                        // It starts at the same place, now in the new layout.
                        wheel(5000., &view, cx);
                        assert_eq!(copied(cx), extended, "{case}, back in view");
                    } else {
                        assert_eq!(extended, text(12), "{case}, extended");
                    }
                }
            }
        }
    }
}

/// A new width alone can bring a block into view or push it out. In view it is
/// selected as it is laid out there, and out of view as it last was in view.
#[gpui::test]
fn a_new_width_brings_an_end_into_view_or_pushes_it_out(cx: &mut TestAppContext) {
    let all = (0..40)
        .map(|ix| format!("w{ix}-words ").repeat(12).trim_end().to_string())
        .collect::<Vec<_>>();
    let (view, cx) = setup(&all.join("\n\n"), true, SelectionFormat::Plain, cx);
    let in_view = |ix: usize, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.is_block_in_view(ix))
    };
    let select = |ix: usize, range: std::ops::Range<usize>, cx: &mut VisualTestContext| {
        let (start, end) = (
            before(&all[ix], range.start, &view, cx),
            before(&all[ix], range.end, &view, cx),
        );
        press(start, cx);
        drag(end, cx);
        release(end, cx);
    };
    for y in [-1000., 1000.] {
        set_width(250., cx);
        wheel(50000., &view, cx);
        wheel(-900., &view, cx);
        let ix = (0..40).find(|ix| in_view(*ix, cx)).unwrap() + 1;
        select(ix, 10..20, cx);
        while in_view(ix, cx) {
            wheel(10., &view, cx);
        }
        set_width(800., cx);
        assert!(in_view(ix, cx));
        select(ix, 30..50, cx);
        wheel(y, &view, cx);
        assert!(!in_view(ix, cx));
        assert_eq!(copied(cx), all[ix][30..50].trim(), "scrolled by {y}");
    }

    wheel(50000., &view, cx);
    let ix = (0..40).rfind(|ix| in_view(*ix, cx)).unwrap() - 1;
    select(ix, 30..50, cx);
    set_width(250., cx);
    assert!(!in_view(ix, cx));
    assert_eq!(copied(cx), all[ix][30..50].trim());
    let end = before(&all[1], 5, &view, cx);
    shift_click(end, cx);
    let text = copied(cx);
    assert_eq!(text.lines().last(), Some(all[ix][..30].trim_end()));
}
