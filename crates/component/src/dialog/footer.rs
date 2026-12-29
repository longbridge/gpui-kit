use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, Div, InteractiveElement as _, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _,
    relative,
};

use gpui_base::LogicalStyledExt as _;

use crate::{
    ActiveTheme as _, StyledExt as _,
    button::Button,
    dialog::{Cancel, Confirm, DialogDispatchAnchor},
    h_flex,
};

/// Footer section of a dialog, typically contains action buttons.
///
/// # Examples
///
/// ```ignore
/// DialogFooter::new()
///     .child(DialogClose::new().trigger(|button| button.label("Cancel")))
///     .child(Button::new("confirm").label("Confirm"))
/// ```
#[derive(IntoElement)]
pub struct DialogFooter {
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl DialogFooter {
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }
}

impl ParentElement for DialogFooter {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Styled for DialogFooter {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for DialogFooter {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        // Mirrored in RTL: the primary action stays on the end edge.
        h_flex()
            .flex_row_dir(cx)
            .gap_2()
            .justify_flex_end()
            .line_height(relative(1.25))
            .rounded_b(cx.theme().radius_lg)
            .refine_style(&self.style)
            .children(self.children)
    }
}

pub trait DialogFooterButton {
    fn is_cancel(&self) -> bool {
        false
    }

    fn is_action(&self) -> bool {
        false
    }
}

/// Runs `activate` when Enter or Space is pressed and released on a control
/// inside `wrapper`. A click on that control bubbles to the wrapper, but GPUI
/// sends a keyboard click only to the focused element.
///
/// The wrapper keeps Enter from the dialog, which would otherwise confirm
/// whichever button is focused.
fn on_keyboard_click(
    wrapper: Div,
    key: &'static str,
    window: &mut Window,
    cx: &mut App,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let pressed = window
        .use_keyed_state(key, cx, |_, _| Rc::new(Cell::new(false)))
        .read(cx)
        .clone();
    let released = pressed.clone();
    wrapper
        .on_key_down(move |event, window, _| {
            let is_activation = matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified();
            // A repeat continues a press made here, or belongs to one made
            // before the dialog opened.
            pressed.set(is_activation && (pressed.get() || !event.is_held));
            if is_activation {
                window.prevent_default();
            }
        })
        .on_key_up(move |_, window, cx| {
            if released.take() {
                activate(window, cx);
            }
        })
}

#[derive(IntoElement)]
pub struct DialogClose {
    base: gpui_base::DialogClose,
    has_trigger: bool,
}

impl DialogClose {
    pub fn new() -> Self {
        Self {
            base: gpui_base::DialogClose::new(),
            has_trigger: false,
        }
    }

    /// Styles a close button whose accessibility and activation are owned by Base.
    pub fn trigger<E: IntoElement>(mut self, build: impl FnOnce(Button) -> E) -> Self {
        self.base = self
            .base
            .trigger(|button| build(Button::new("close").with_base(button)));
        self.has_trigger = true;
        self
    }
}

impl ParentElement for DialogClose {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements);
    }
}

impl RenderOnce for DialogClose {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .size_full()
            // The button of a trigger already closes the dialog itself.
            .when(!self.has_trigger, |this| {
                let anchor = DialogDispatchAnchor::new("dialog-close-key-anchor", window, cx);
                on_keyboard_click(
                    this.child(anchor.element()),
                    "dialog-close-pressed",
                    window,
                    cx,
                    move |window, cx| anchor.dispatch(&Cancel, window, cx),
                )
            })
            .child(self.base)
    }
}

#[derive(IntoElement)]
pub struct DialogAction {
    children: Vec<AnyElement>,
}

impl DialogAction {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
        }
    }
}

impl ParentElement for DialogAction {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for DialogAction {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let anchor = DialogDispatchAnchor::new("dialog-action-anchor", window, cx);
        let key_anchor = anchor.clone();
        on_keyboard_click(
            div().size_full(),
            "dialog-action-pressed",
            window,
            cx,
            move |window, cx| key_anchor.dispatch(&Confirm { secondary: false }, window, cx),
        )
        .id("dialog-action")
        .child(anchor.element())
        .on_click(move |_, window, cx| anchor.dispatch(&Confirm { secondary: false }, window, cx))
        .children(self.children)
    }
}
