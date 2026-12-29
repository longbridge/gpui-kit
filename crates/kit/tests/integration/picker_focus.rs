//! Focus leaves an open Select or Combobox the way it leaves a closed one: Tab
//! and Shift-Tab reach the controls beside it, and its list goes away.
//!
//! Keys go through `simulate_keystrokes`, not `press`: `press` redraws the
//! window after each key, which hides a list that closed without asking for a
//! frame of its own.

use crate::common;
use gpui_kit::base::Root;
use gpui_kit::component::{
    IndexPath, WindowExt as _,
    button::Button,
    combobox::{Combobox, ComboboxEvent, ComboboxState},
    scroll::ScrollableElement as _,
    select::{SearchableVec, Select, SelectState},
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyElement, App, Context, DismissEvent, ElementId, Entity, Focusable as _, KeyBinding,
    Subscription, TestAppContext, Window, WindowHandle, actions, div, prelude::*, px, size,
};
use std::{cell::Cell, rc::Rc};

type Items = SearchableVec<&'static str>;

#[derive(Clone)]
enum Picker {
    Select(Entity<SelectState<Items>>),
    Combobox(Entity<ComboboxState<Items>>),
}

impl Picker {
    /// A select and a combobox, each with and without a search input.
    const ALL: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

    fn new(combobox: bool, searchable: bool, window: &mut Window, cx: &mut App) -> Self {
        let items = SearchableVec::new(vec!["Apple", "Banana", "Cherry"]);
        let selected = IndexPath::new(0);
        if combobox {
            Self::Combobox(cx.new(|cx| {
                ComboboxState::new(items, vec![selected], window, cx).searchable(searchable)
            }))
        } else {
            Self::Select(cx.new(|cx| {
                SelectState::new(items, Some(selected), window, cx).searchable(searchable)
            }))
        }
    }

    fn id(&self) -> ElementId {
        match self {
            Self::Select(state) => ("select", state.entity_id()).into(),
            Self::Combobox(state) => ("multi-combo-box", state.entity_id()).into(),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Select(state) => state.read(cx).focus_handle(cx).focus(window, cx),
            Self::Combobox(state) => state.read(cx).focus_handle(cx).focus(window, cx),
        }
    }

    fn element(&self, footer: bool) -> AnyElement {
        match self {
            Self::Select(state) => Select::new(state).into_any_element(),
            Self::Combobox(state) => Combobox::new(state)
                .when(footer, |this| {
                    this.footer(|_, _| Button::new("footer").label("Footer"))
                })
                .into_any_element(),
        }
    }
}

/// What a form draws around its picker.
#[derive(Clone, Copy)]
struct Layout {
    before: bool,
    after: bool,
    footer: bool,
}

impl Layout {
    const BETWEEN: Self = Self {
        before: true,
        after: true,
        footer: false,
    };
}

struct Form {
    picker: Picker,
    layout: Layout,
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .when(self.layout.before, |this| {
                this.child(Button::new("first").label("First"))
                    .child(Button::new("before").label("Before"))
            })
            .child(self.picker.element(self.layout.footer))
            .when(self.layout.after, |this| {
                this.child(Button::new("after").label("After"))
                    .child(Button::new("last").label("Last"))
            })
    }
}

/// Opens a form and then its picker's list, from the keyboard.
fn open(
    cx: &mut TestAppContext,
    combobox: bool,
    searchable: bool,
    layout: Layout,
) -> (WindowHandle<Root>, Picker) {
    let (handle, form) = common::open_window(cx, None, |window, cx| {
        let picker = Picker::new(combobox, searchable, window, cx);
        cx.new(|_| Form { picker, layout })
    });
    let picker = form.read_with(cx, |form, _| form.picker.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let keys = if layout.before {
        "tab tab tab enter"
    } else {
        "tab enter"
    };
    cx.simulate_keystrokes(handle.into(), keys);
    assert!(is_open(handle, &picker, cx));
    (handle, picker)
}

/// Whether the last frame drew the picker open.
fn is_open(handle: WindowHandle<Root>, picker: &Picker, cx: &mut TestAppContext) -> bool {
    cx.update_window(handle.into(), |_, window, _| {
        window.find(picker.id()).expanded() == Some(true)
    })
    .unwrap()
}

/// Counts the reports of a closed list: a select dismisses, a combobox
/// confirms its selection.
fn count_closed(picker: &Picker, cx: &mut TestAppContext) -> (Rc<Cell<usize>>, Subscription) {
    let closed = Rc::new(Cell::new(0));
    let count = closed.clone();
    let subscription = cx.update(|cx| match picker {
        Picker::Select(state) => cx.subscribe(state, move |_, _: &DismissEvent, _| {
            count.set(count.get() + 1);
        }),
        Picker::Combobox(state) => {
            cx.subscribe(state, move |_, event: &ComboboxEvent<Items>, _| {
                if matches!(event, ComboboxEvent::Confirm(_)) {
                    count.set(count.get() + 1);
                }
            })
        }
    });
    (closed, subscription)
}

#[gpui_kit::test]
fn tab_and_shift_tab_leave_an_open_picker_for_the_controls_beside_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (combobox, searchable) in Picker::ALL {
        for (key, target) in [("tab", "After"), ("shift-tab", "Before")] {
            let case = format!("combobox: {combobox}, searchable: {searchable}, key: {key}");
            let (handle, picker) = open(cx, combobox, searchable, Layout::BETWEEN);
            let (closed, _subscription) = count_closed(&picker, cx);
            cx.simulate_keystrokes(handle.into(), key);

            cx.update_window(handle.into(), |_, window, _| {
                assert_eq!(window.find_by_label(target).focused(), Some(true), "{case}");
            })
            .unwrap();
            assert!(!is_open(handle, &picker, cx), "{case}");
            assert_eq!(closed.get(), 1, "{case}");
        }
    }
}

#[gpui_kit::test]
fn a_picker_that_loses_focus_draws_its_list_closed(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (combobox, searchable) in Picker::ALL {
        let (handle, picker) = open(cx, combobox, searchable, Layout::BETWEEN);
        // The application moves focus, so no key closes the list first.
        cx.update_window(handle.into(), |_, window, cx| window.focus_next(cx))
            .unwrap();
        cx.run_until_parked();
        assert!(
            !is_open(handle, &picker, cx),
            "combobox: {combobox}, searchable: {searchable}"
        );
    }
}

/// The list is in a `deferred`, so the `Positioner` that places it adds no id to
/// the path of its items.
#[gpui_kit::test]
fn an_open_list_has_no_positioner_id(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    for (combobox, searchable) in Picker::ALL {
        let (handle, _) = open(cx, combobox, searchable, Layout::BETWEEN);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let item = window.find_by_label("Banana");
            let path = format!("{:?}", item.path());
            assert!(!path.contains("Positioner"), "{path}");
        })
        .unwrap();
    }
}

/// The labels of the form's buttons that hold the focus.
fn focused_buttons(
    handle: WindowHandle<Root>,
    layout: Layout,
    cx: &mut TestAppContext,
) -> Vec<&'static str> {
    let before = layout.before.then_some(["First", "Before"]);
    let after = layout.after.then_some(["After", "Last"]);
    cx.update_window(handle.into(), |_, window, _| {
        before
            .into_iter()
            .chain(after)
            .flatten()
            .filter(|label| window.find_by_label(label).focused() == Some(true))
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn leaving_an_open_picker_at_the_end_of_the_window_wraps_around(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (combobox, searchable) in Picker::ALL {
        for footer in [false, true] {
            if footer && !combobox {
                continue;
            }
            for (key, before, target) in [("tab", true, "First"), ("shift-tab", false, "Last")] {
                let layout = Layout {
                    before,
                    after: !before,
                    footer,
                };
                let case = format!(
                    "combobox: {combobox}, searchable: {searchable}, footer: {footer}, key: {key}"
                );
                let (handle, picker) = open(cx, combobox, searchable, layout);
                let (closed, _subscription) = count_closed(&picker, cx);
                cx.simulate_keystrokes(handle.into(), key);
                assert_eq!(focused_buttons(handle, layout, cx), [target], "{case}");
                assert!(!is_open(handle, &picker, cx), "{case}");
                assert_eq!(closed.get(), 1, "{case}");
            }
        }
    }
}

/// A window with a control of its own behind a dialog.
struct Background;

impl Render for Background {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(Button::new("background").label("Background"))
    }
}

#[gpui_kit::test]
fn leaving_an_open_picker_at_the_end_of_a_dialog_stays_in_the_dialog(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    for (combobox, searchable) in Picker::ALL {
        for footer in [false, true] {
            if footer && !combobox {
                continue;
            }
            for (key, before, target) in [("tab", true, "First"), ("shift-tab", false, "Last")] {
                let layout = Layout {
                    before,
                    after: !before,
                    footer,
                };
                let case = format!(
                    "combobox: {combobox}, searchable: {searchable}, footer: {footer}, key: {key}"
                );
                let (handle, _) =
                    common::open_window(cx, Some(size(px(800.), px(600.))), |_, cx| {
                        cx.new(|_| Background)
                    });
                let picker = cx
                    .update_window(handle.into(), |_, window, cx| {
                        window.activate_window();
                        window.render_frame(cx);
                        let picker = Picker::new(combobox, searchable, window, cx);
                        let form = cx.new(|_| Form {
                            picker: picker.clone(),
                            layout,
                        });
                        window.open_dialog(cx, move |dialog, _, _| {
                            dialog.close_button(false).child(form.clone())
                        });
                        picker
                    })
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    assert!(window.find("dialog").visible(), "{case}");
                    picker.focus(window, cx);
                })
                .unwrap();
                cx.simulate_keystrokes(handle.into(), "enter");
                assert!(is_open(handle, &picker, cx), "{case}");

                cx.simulate_keystrokes(handle.into(), key);
                assert_eq!(focused_buttons(handle, layout, cx), [target], "{case}");
                assert!(!is_open(handle, &picker, cx), "{case}");
            }
        }
    }
}

actions!(picker_focus, [AppTab]);

/// A picker at the end of a form taller than its scroll area.
struct TallForm {
    picker: Picker,
}

impl Render for TallForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().key_context("TallForm").h(px(100.)).child(
            div()
                .child(Button::new("first").label("First"))
                .child(div().h(px(400.)))
                .child(self.picker.element(true))
                .overflow_y_scrollbar(),
        )
    }
}

/// Opens a tall form, scrolled to its picker, and the picker's list.
fn open_tall(cx: &mut TestAppContext, combobox: bool) -> (WindowHandle<Root>, Picker) {
    let (handle, form) = common::open_window(cx, None, |window, cx| {
        let picker = Picker::new(combobox, true, window, cx);
        cx.new(|_| TallForm { picker })
    });
    let picker = form.read_with(cx, |form, _| form.picker.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle.into(), "shift-tab enter");
    assert!(is_open(handle, &picker, cx));
    (handle, picker)
}

#[gpui_kit::test]
fn leaving_an_open_picker_scrolls_to_the_control_it_wraps_around_to(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for combobox in [false, true] {
        let (handle, _) = open_tall(cx, combobox);
        let is_first_shown = |cx: &mut TestAppContext| {
            cx.update_window(handle.into(), |_, window, _| {
                let first = window.find("first");
                (first.focused() == Some(true), first.visible())
            })
            .unwrap()
        };
        assert_eq!(is_first_shown(cx), (false, false), "combobox: {combobox}");
        cx.simulate_keystrokes(handle.into(), "tab");
        cx.run_until_parked();
        assert_eq!(is_first_shown(cx), (true, true), "combobox: {combobox}");
    }
}

#[gpui_kit::test]
fn an_open_picker_keeps_the_focus_when_the_application_takes_tab(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.on_action(|_: &AppTab, _| {});
        cx.bind_keys([KeyBinding::new("tab", AppTab, Some("TallForm"))]);
    });
    for combobox in [false, true] {
        let (handle, picker) = open_tall(cx, combobox);
        cx.simulate_keystrokes(handle.into(), "tab");
        cx.update_window(handle.into(), |_, window, _| {
            assert_eq!(window.find(picker.id()).focused(), Some(true));
        })
        .unwrap();
        assert!(!is_open(handle, &picker, cx), "combobox: {combobox}");
    }
}
