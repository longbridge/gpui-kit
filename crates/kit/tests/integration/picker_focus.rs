//! Focus leaves an open Select or Combobox the way it leaves a closed one: Tab
//! and Shift-Tab reach the controls beside it, and its list goes away.
//!
//! Keys go through `simulate_keystrokes`, not `press`: `press` redraws the
//! window after each key, which hides a list that closed without asking for a
//! frame of its own.

use crate::common;
use gpui_kit::base::Root;
use gpui_kit::component::{
    IndexPath,
    button::Button,
    combobox::{Combobox, ComboboxEvent, ComboboxState},
    select::{SearchableVec, Select, SelectState},
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyElement, App, Context, DismissEvent, ElementId, Entity, TestAppContext, Window,
    WindowHandle, div, prelude::*,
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

    fn element(&self) -> AnyElement {
        match self {
            Self::Select(state) => Select::new(state).into_any_element(),
            Self::Combobox(state) => Combobox::new(state).into_any_element(),
        }
    }
}

struct Form {
    picker: Picker,
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .child(Button::new("first").label("First"))
            .child(Button::new("before").label("Before"))
            .child(self.picker.element())
            .child(Button::new("after").label("After"))
            .child(Button::new("last").label("Last"))
    }
}

/// Opens a form and then its picker's list, from the keyboard.
fn open(cx: &mut TestAppContext, combobox: bool, searchable: bool) -> (WindowHandle<Root>, Picker) {
    let (handle, form) = common::open_window(cx, None, |window, cx| {
        let picker = Picker::new(combobox, searchable, window, cx);
        cx.new(|_| Form { picker })
    });
    let picker = form.read_with(cx, |form, _| form.picker.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(handle.into(), "tab tab tab enter");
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

#[gpui_kit::test]
fn tab_and_shift_tab_leave_an_open_picker_for_the_controls_beside_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (combobox, searchable) in Picker::ALL {
        for (key, target) in [("tab", "After"), ("shift-tab", "Before")] {
            let case = format!("combobox: {combobox}, searchable: {searchable}, key: {key}");
            let (handle, picker) = open(cx, combobox, searchable);
            // A select reports a closed list by dismissing, a combobox by
            // confirming its selection.
            let closed = Rc::new(Cell::new(0));
            let _subscription = cx.update(|cx| {
                let closed = closed.clone();
                match &picker {
                    Picker::Select(state) => cx.subscribe(state, move |_, _: &DismissEvent, _| {
                        closed.set(closed.get() + 1);
                    }),
                    Picker::Combobox(state) => {
                        cx.subscribe(state, move |_, event: &ComboboxEvent<Items>, _| {
                            if matches!(event, ComboboxEvent::Confirm(_)) {
                                closed.set(closed.get() + 1);
                            }
                        })
                    }
                }
            });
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
        let (handle, picker) = open(cx, combobox, searchable);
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
