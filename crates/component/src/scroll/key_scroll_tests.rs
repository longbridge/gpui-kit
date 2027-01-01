//! A key that scrolls a component shows its scrollbar, and a scroll the
//! application makes does not, in every component that scrolls by keyboard.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point, Render, ScrollHandle,
    ScrollStrategy, StatefulInteractiveElement as _, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px,
};
use gpui_base::TreeItem;

use super::{ScrollableElement as _, ScrollbarHandle as _, ScrollbarMode};
use crate::{
    IndexPath, Root, Theme,
    button::Button,
    command::{Command, CommandItem, CommandState},
    input::{Editor, EditorState, Input, InputState, Textarea, TextareaState},
    list::{List, ListDelegate, ListItem, ListState},
    table::{Column, DataTable, TableDelegate, TableState},
    tree::{Tree, TreeState},
};

const TEXT_LINES: usize = 60;

/// A component in a 240 x 200 area.
struct Case {
    focus: FocusHandle,
    render: Box<dyn Fn() -> AnyElement>,
    offset: Box<dyn Fn(&App) -> Point<Pixels>>,
    /// Scrolls it as an application does.
    scroll: Box<dyn Fn(&mut Window, &mut App)>,
}

struct CaseView(Rc<Case>);

impl Render for CaseView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(240.)).h(px(200.)).child((self.0.render)())
    }
}

type Build = fn(&mut Window, &mut App) -> Case;

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

fn open(cx: &mut TestAppContext, build: Build) -> (Rc<Case>, &mut VisualTestContext) {
    cx.update(crate::init);
    cx.update(|cx| Theme::set_scrollbar_mode(ScrollbarMode::Scrolling, cx));
    let mut case = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let built = Rc::new(build(window, cx));
        case = Some(built.clone());
        let view = cx.new(|_| CaseView(built));
        Root::new(view, window, cx)
    });
    let case = case.unwrap();
    cx.update(|window, cx| {
        window.activate_window();
        case.focus.focus(window, cx);
    });
    draw(cx);
    draw(cx);
    (case, cx)
}

/// Whether the scrollbar takes a press on its track: a hidden one leaves the
/// press to the content, and the offset stays where it was.
fn is_shown(at: Point<Pixels>, case: &Case, cx: &mut VisualTestContext) -> bool {
    let before = cx.update(|_, cx| (case.offset)(cx));
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
    draw(cx);
    let moved = cx.update(|_, cx| (case.offset)(cx)) != before;
    cx.simulate_mouse_up(at, gpui::MouseButton::Left, Default::default());
    moved
}

/// Presses `keys` one by one, then checks the scrollbar at `track`.
#[track_caller]
fn assert_keys_show(cx: &mut TestAppContext, build: Build, keys: &str, track: Point<Pixels>) {
    let (case, cx) = open(cx, build);
    assert!(!is_shown(track, &case, cx), "hidden before any scroll");

    let (case, cx) = open(cx, build);
    let before = cx.update(|_, cx| (case.offset)(cx));
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        draw(cx);
    }
    assert_ne!(
        cx.update(|_, cx| (case.offset)(cx)),
        before,
        "`{keys}` scrolls"
    );
    assert!(is_shown(track, &case, cx), "`{keys}` shows the scrollbar");
}

#[track_caller]
fn assert_application_scroll_stays_hidden(
    cx: &mut TestAppContext,
    build: Build,
    track: Point<Pixels>,
) {
    let (case, cx) = open(cx, build);
    let before = cx.update(|_, cx| (case.offset)(cx));
    // A key was the last input, but it scrolled nothing.
    cx.simulate_keystrokes("f7");
    cx.update(|window, cx| (case.scroll)(window, cx));
    draw(cx);
    assert_ne!(
        cx.update(|_, cx| (case.offset)(cx)),
        before,
        "the application scrolls"
    );
    assert!(!is_shown(track, &case, cx), "the scrollbar stays hidden");
}

const RIGHT_EDGE: Point<Pixels> = point(px(235.), px(180.));
const BOTTOM_EDGE: Point<Pixels> = point(px(200.), px(195.));

struct Rows;

impl ListDelegate for Rows {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        60
    }

    fn set_selected_index(
        &mut self,
        _: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        Some(ListItem::new(ix.row).h(px(30.)))
    }
}

fn list_case(searchable: bool, window: &mut Window, cx: &mut App) -> Case {
    let state = cx.new(|cx| ListState::new(Rows, window, cx).searchable(searchable));
    list_of(state, cx)
}

fn list_of(state: Entity<ListState<Rows>>, cx: &mut App) -> Case {
    Case {
        focus: state.focus_handle(cx),
        render: Box::new({
            let state = state.clone();
            move || List::new(&state).into_any_element()
        }),
        offset: Box::new({
            let state = state.clone();
            move |cx| state.read(cx).scroll_handle().offset()
        }),
        scroll: Box::new(move |window, cx| {
            state.update(cx, |state, cx| {
                state.scroll_to_item(IndexPath::new(12), ScrollStrategy::Top, window, cx)
            })
        }),
    }
}

fn multiple_list(window: &mut Window, cx: &mut App) -> Case {
    let state = cx.new(|cx| ListState::new(Rows, window, cx).multiple(true));
    list_of(state, cx)
}

fn list(window: &mut Window, cx: &mut App) -> Case {
    list_case(false, window, cx)
}

fn searchable_list(window: &mut Window, cx: &mut App) -> Case {
    list_case(true, window, cx)
}

fn tree(_: &mut Window, cx: &mut App) -> Case {
    let items: Vec<_> = (0..60)
        .map(|ix| TreeItem::new(format!("{ix}"), format!("{ix}")))
        .collect();
    let state = cx.new(|cx| TreeState::new(cx).items(items));
    Case {
        focus: state.focus_handle(cx),
        render: Box::new({
            let state = state.clone();
            move || {
                Tree::new(&state, |ix, _, _, _, _| ListItem::new(ix).h(px(30.))).into_any_element()
            }
        }),
        offset: Box::new({
            let state = state.clone();
            move |cx| state.read(cx).scroll_handle().offset()
        }),
        scroll: Box::new(move |_, cx| {
            state.update(cx, |state, cx| {
                state.scroll_to_item(12, ScrollStrategy::Top);
                cx.notify();
            })
        }),
    }
}

fn command(window: &mut Window, cx: &mut App) -> Case {
    let state = cx.new(|cx| CommandState::new(window, cx));
    Case {
        focus: state.focus_handle(cx),
        render: Box::new({
            let state = state.clone();
            move || {
                Command::new(&state)
                    .max_h(px(150.))
                    .items((0..60).map(|ix| CommandItem::new().label(format!("Item {ix}"))))
                    .into_any_element()
            }
        }),
        offset: Box::new({
            let state = state.clone();
            move |cx| state.read(cx).scroll_handle.offset()
        }),
        scroll: Box::new(move |_, cx| {
            state.update(cx, |state, cx| {
                state.scroll_handle.scroll_to_item(12, ScrollStrategy::Top);
                cx.notify();
            })
        }),
    }
}

struct Cells;

impl TableDelegate for Cells {
    fn columns_count(&self, _: &App) -> usize {
        12
    }

    fn rows_count(&self, _: &App) -> usize {
        60
    }

    fn column(&self, ix: usize, _: &App) -> Column {
        Column::new(format!("{ix}"), format!("{ix}")).width(px(80.))
    }

    fn render_td(
        &mut self,
        row: usize,
        _: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(row.to_string())
    }
}

fn table_of<D: TableDelegate>(state: Entity<TableState<D>>, sideways: bool, cx: &mut App) -> Case {
    Case {
        focus: state.focus_handle(cx),
        render: Box::new({
            let state = state.clone();
            move || DataTable::new(&state).into_any_element()
        }),
        offset: Box::new({
            let state = state.clone();
            move |cx| {
                let state = state.read(cx);
                point(
                    state.horizontal_scroll_handle.offset().x,
                    state.vertical_scroll_handle.offset().y,
                )
            }
        }),
        scroll: Box::new(move |_, cx| {
            state.update(cx, |state, cx| {
                if sideways {
                    state.scroll_to_col(5, cx);
                } else {
                    state.scroll_to_row(12, cx);
                }
                cx.notify();
            })
        }),
    }
}

fn table_rows(window: &mut Window, cx: &mut App) -> Case {
    let state = cx.new(|cx| TableState::new(Cells, window, cx));
    table_of(state, false, cx)
}

fn table_columns(window: &mut Window, cx: &mut App) -> Case {
    let state = cx.new(|cx| TableState::new(Cells, window, cx));
    table_of(state, true, cx)
}

fn lines() -> String {
    (0..TEXT_LINES).map(|ix| format!("Line {ix}\n")).collect()
}

fn textarea(window: &mut Window, cx: &mut App) -> Case {
    let state = cx.new(|cx| TextareaState::new(window, cx).default_value(lines()));
    Case {
        focus: state.focus_handle(cx),
        render: Box::new({
            let state = state.clone();
            move || Textarea::new(&state).h_full().into_any_element()
        }),
        offset: Box::new({
            let state = state.clone();
            move |cx| state.read(cx).scroll_offset()
        }),
        scroll: Box::new(move |_, cx| {
            state.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(-200.)), cx)
            })
        }),
    }
}

fn editor(window: &mut Window, cx: &mut App) -> Case {
    let state = cx.new(|cx| EditorState::new(window, cx).default_value(lines()));
    Case {
        focus: state.focus_handle(cx),
        render: Box::new({
            let state = state.clone();
            move || Editor::new(&state).h_full().into_any_element()
        }),
        offset: Box::new({
            let state = state.clone();
            move |cx| state.read(cx).scroll_offset()
        }),
        scroll: Box::new(move |_, cx| {
            state.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(-200.)), cx)
            })
        }),
    }
}

/// Two buttons in a scroll area, the second one out of view.
fn scroll_area(_: &mut Window, cx: &mut App) -> Case {
    let handle = ScrollHandle::new();
    Case {
        focus: cx.focus_handle(),
        render: Box::new({
            let handle = handle.clone();
            move || {
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .id("area")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&handle)
                            .child(Button::new("first").label("First"))
                            .child(div().h(px(400.)))
                            .child(Button::new("second").label("Second"))
                            .child(div().h(px(400.))),
                    )
                    .vertical_scrollbar(&handle)
                    .into_any_element()
            }
        }),
        offset: Box::new({
            let handle = handle.clone();
            move |_| handle.offset()
        }),
        scroll: Box::new(move |_, _| handle.set_offset(point(px(0.), px(-200.)))),
    }
}

#[gpui::test]
fn keys_show_the_scrollbar_of_a_list(cx: &mut TestAppContext) {
    assert_keys_show(cx, list, "down pagedown pagedown", RIGHT_EDGE);
    assert_keys_show(
        cx,
        list,
        "down down down down down down down down",
        RIGHT_EDGE,
    );
}

#[gpui::test]
fn extending_the_selection_shows_the_scrollbar_of_a_list(cx: &mut TestAppContext) {
    let keys = "down shift-down shift-down shift-down shift-down shift-down shift-down shift-down";
    assert_keys_show(cx, multiple_list, keys, RIGHT_EDGE);
}

/// The input keeps the focus, and its Down key moves the selection of the list
/// in the popup.
#[gpui::test]
fn keys_show_the_scrollbar_of_the_list_under_an_input(cx: &mut TestAppContext) {
    let build: Build = |window, cx| {
        let list = cx.new(|cx| ListState::new(Rows, window, cx));
        let input = cx.new(|cx| InputState::new(window, cx));
        let case = list_of(list.clone(), cx);
        Case {
            focus: input.focus_handle(cx),
            render: Box::new(move || Input::new(&input).list(&list).into_any_element()),
            ..case
        }
    };
    let (case, cx) = open(cx, build);
    cx.simulate_input("a");
    draw(cx);
    for _ in 0..20 {
        cx.simulate_keystrokes("down");
        draw(cx);
    }
    assert!(cx.update(|_, cx| (case.offset)(cx)).y < px(0.));
    // The popup is as wide as the input and starts under it.
    assert!(is_shown(point(px(230.), px(60.)), &case, cx));
}

/// The query input has the focus, outside the viewport of the list.
#[gpui::test]
fn keys_show_the_scrollbar_of_a_searchable_list(cx: &mut TestAppContext) {
    let keys = "down down down down down down down down";
    assert_keys_show(cx, searchable_list, keys, RIGHT_EDGE);
}

#[gpui::test]
fn keys_show_the_scrollbar_of_a_tree(cx: &mut TestAppContext) {
    assert_keys_show(
        cx,
        tree,
        "down down down down down down down down",
        RIGHT_EDGE,
    );
    // The first letters of a label select its entry.
    assert_keys_show(cx, tree, "3 0", RIGHT_EDGE);
}

#[gpui::test]
fn keys_show_the_scrollbar_of_a_command(cx: &mut TestAppContext) {
    assert_keys_show(
        cx,
        command,
        "down down down down down down down down down",
        RIGHT_EDGE,
    );
}

#[gpui::test]
fn keys_show_the_scrollbars_of_a_table(cx: &mut TestAppContext) {
    assert_keys_show(cx, table_rows, "down pagedown pagedown", RIGHT_EDGE);
    assert_keys_show(cx, table_columns, "right right right right", BOTTOM_EDGE);
}

#[gpui::test]
fn keys_show_the_scrollbar_of_a_textarea(cx: &mut TestAppContext) {
    assert_keys_show(cx, textarea, "pagedown pagedown", RIGHT_EDGE);
}

#[gpui::test]
fn keys_show_the_scrollbar_of_an_editor(cx: &mut TestAppContext) {
    assert_keys_show(cx, editor, "pagedown pagedown", RIGHT_EDGE);
}

#[gpui::test]
fn tabbing_to_a_control_shows_the_scrollbar_of_the_area_around_it(cx: &mut TestAppContext) {
    assert_keys_show(cx, scroll_area, "tab tab", RIGHT_EDGE);
}

#[gpui::test]
fn scrolls_the_application_makes_show_no_scrollbar(cx: &mut TestAppContext) {
    for build in [
        list,
        searchable_list,
        tree,
        command,
        table_rows,
        textarea,
        editor,
        scroll_area,
    ] as [Build; 8]
    {
        assert_application_scroll_stays_hidden(cx, build, RIGHT_EDGE);
    }
    assert_application_scroll_stays_hidden(cx, table_columns, BOTTOM_EDGE);
}

/// Typing at the end of a text that is out of view scrolls to the caret, but
/// moves it with no key binding.
#[gpui::test]
fn typing_shows_no_scrollbar(cx: &mut TestAppContext) {
    let (case, cx) = open(cx, textarea);
    cx.update(|window, cx| (case.scroll)(window, cx));
    draw(cx);
    let before = cx.update(|_, cx| (case.offset)(cx));
    cx.simulate_input("a");
    draw(cx);
    assert_ne!(cx.update(|_, cx| (case.offset)(cx)), before);
    assert!(!is_shown(RIGHT_EDGE, &case, cx));
}

/// A key that changes nothing draws no frame. The scroll after it is the
/// application's, as when a table follows a new row.
#[gpui::test]
fn a_key_that_scrolls_nothing_claims_no_later_scroll(cx: &mut TestAppContext) {
    let unselectable: Build = |window, cx| {
        let state = cx.new(|cx| TableState::new(Cells, window, cx).row_selectable(false));
        table_of(state, false, cx)
    };
    // The first row is selected already.
    let multiple: Build = |window, cx| {
        let state = cx.new(|cx| TableState::new(Cells, window, cx).multiple(true));
        table_of(state, false, cx)
    };
    // The caret is at the start already, and does not blink.
    let text: Build = |window, cx| {
        Theme::update(cx, |theme| {
            theme.cursor_blink = crate::input::CursorBlink::steady()
        });
        textarea(window, cx)
    };
    for (build, first, key) in [
        (unselectable, "f7", "down"),
        (multiple, "down", "shift-up"),
        (text, "f7", "left"),
    ] {
        let (case, cx) = open(cx, build);
        // The first key after the pointer redraws by itself, the next one does not.
        cx.simulate_keystrokes(first);
        draw(cx);
        cx.simulate_keystrokes(key);
        while cx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {}
        cx.update(|window, cx| (case.scroll)(window, cx));
        draw(cx);
        assert!(cx.update(|_, cx| (case.offset)(cx)).y < px(0.), "{key}");
        assert!(!is_shown(RIGHT_EDGE, &case, cx), "{key}");
    }
}

/// A key in one text and a scroll the application makes in another, in the
/// same frame: only the text with the key follows the user.
#[gpui::test]
fn a_key_in_one_text_leaves_the_scrollbar_of_another_hidden(cx: &mut TestAppContext) {
    let build: Build = |window, cx| {
        let keyed = cx.new(|cx| TextareaState::new(window, cx).default_value(lines()));
        let followed = cx.new(|cx| TextareaState::new(window, cx).default_value(lines()));
        Case {
            focus: keyed.focus_handle(cx),
            render: Box::new({
                let followed = followed.clone();
                move || {
                    div()
                        .child(div().h(px(100.)).child(Textarea::new(&keyed).h_full()))
                        .child(div().h(px(100.)).child(Textarea::new(&followed).h_full()))
                        .into_any_element()
                }
            }),
            offset: Box::new({
                let followed = followed.clone();
                move |cx| followed.read(cx).scroll_offset()
            }),
            scroll: Box::new(move |_, cx| {
                followed.update(cx, |state, cx| {
                    state.set_scroll_offset(point(px(0.), px(-200.)), cx)
                })
            }),
        }
    };
    let (case, cx) = open(cx, build);
    cx.update(|window, cx| {
        let key = gpui::Keystroke::parse("pagedown").unwrap();
        assert!(window.dispatch_keystroke(key, cx));
        (case.scroll)(window, cx);
    });
    draw(cx);
    assert!(cx.update(|_, cx| (case.offset)(cx)).y < px(0.));
    assert!(!is_shown(RIGHT_EDGE, &case, cx));
}
