use crate::theme::ActiveTheme;
use gpui::{
    AnyElement, App, Entity, FocusHandle, Focusable, InteractiveElement as _,
    StatefulInteractiveElement as _, Window, div, px,
};
use gpui::{
    IntoElement, ParentElement, RenderOnce, SharedString, StyleRefinement, Styled, TextAlign,
    prelude::FluentBuilder as _,
};

use crate::{Disableable, Icon, IconName, Sizable, Size, StyleSized as _, StyledExt as _};

use super::{Input, InputState, input::input_style};
use crate::ThemeStyled as _;
use gpui_base::NumberInput as BaseNumberInput;
pub use gpui_base::{NumberInputEvent, NumberStep, StepAction};
use rust_i18n::t;

/// A number input element with increment and decrement buttons.
#[derive(IntoElement)]
pub struct NumberInput {
    state: Entity<InputState>,
    placeholder: SharedString,
    size: Size,
    prefix: Option<AnyElement>,
    suffix: Option<AnyElement>,
    appearance: bool,
    focus_ring_enabled: bool,
    disabled: bool,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    stepper: bool,
    style: StyleRefinement,
}

impl NumberInput {
    /// Create a new [`NumberInput`] element bind to the [`InputState`].
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            size: Size::default(),
            placeholder: SharedString::default(),
            prefix: None,
            suffix: None,
            appearance: true,
            focus_ring_enabled: true,
            disabled: false,
            accessibility_label: None,
            accessibility_id: None,
            stepper: true,
            style: StyleRefinement::default(),
        }
    }

    /// Set the placeholder text of the number input.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Set the prefix element of the number input.
    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.prefix = Some(prefix.into_any_element());
        self
    }

    /// Set the suffix element of the number input.
    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.suffix = Some(suffix.into_any_element());
        self
    }

    /// Set the appearance of the number input, if false will no border and background.
    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }

    /// Set the name a screen reader announces.
    ///
    /// A number input has no visible text of its own to be named by, so set
    /// this whenever it is shown without one, for example next to a separate
    /// label. This does not change what is displayed.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set whether the increment and decrement buttons are rendered.
    ///
    /// The buttons are rendered by default. Up and Down keys continue to step the
    /// value when the buttons are omitted.
    pub fn stepper(mut self, stepper: bool) -> Self {
        self.stepper = stepper;
        self
    }
}

impl Disableable for NumberInput {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl crate::FocusableExt for NumberInput {
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring_enabled = enabled;
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.focus_ring_enabled
    }
}

impl Focusable for NumberInput {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Sizable for NumberInput {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for NumberInput {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for NumberInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.placeholder.is_empty()
            && self.state.read(cx).presentation().placeholder() != &self.placeholder
        {
            self.state.update(cx, |state, cx| {
                state.set_placeholder(self.placeholder.clone(), window, cx);
            });
        }

        let focused = self.state.read(cx).focus_handle(cx).is_focused(window) && !self.disabled;
        let (bg, _) = input_style(self.disabled, cx);
        let border_color = if self.disabled {
            cx.theme().input.opacity(0.5)
        } else {
            cx.theme().input
        };
        // Transparent like a ghost button, but tinted to the frame on hover.
        let button_foreground = cx.theme().secondary_foreground;
        let button_hover = cx.theme().input.opacity(0.4);
        let button_active = cx.theme().input.opacity(0.6);
        // A step button at the `min`/`max` bound is disabled on its own, and
        // takes the ghost Button's disabled foreground. A disabled input dims
        // the whole frame instead, so the buttons keep their color there.
        let button_disabled_foreground = cx.theme().muted_foreground.opacity(0.5);
        let input_disabled = self.disabled;
        let button_size = self.size;
        // The buttons sit inside the 1px frame, so their corners are a pixel
        // tighter than the frame's, or they paint over its inner curve.
        let button_radius = if self.appearance {
            (cx.theme().radius - px(1.)).max(px(0.))
        } else {
            cx.theme().radius
        };
        let base_state = self.state.clone();
        let content = BaseNumberInput::new(&base_state)
            .disabled(self.disabled)
            .stepper(self.stepper)
            .when_some(self.accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            .size_full()
            .when(self.stepper, |this| {
                this.decrement_button(move |this| {
                    this.accessibility_label(t!("Input.Decrement"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(button_foreground)
                        .hover(move |this| this.bg(button_hover))
                        .active(move |this| this.bg(button_active))
                        .when(!input_disabled, |this| {
                            this.styles(|styles| {
                                styles
                                    .disabled(|style| style.text_color(button_disabled_foreground))
                            })
                        })
                        // The frame owns the control height, so the buttons fill it
                        // rather than setting their own and outgrowing the border.
                        .h_full()
                        .map(|this| match button_size {
                            Size::XSmall | Size::Small => this.min_w_6(),
                            Size::Medium | Size::Large => this.min_w_8(),
                            Size::Size(size) => this.min_w(size),
                        })
                        // Only the outer corners are rounded, to follow the frame.
                        .rounded_tl(button_radius)
                        .rounded_bl(button_radius)
                        .child(Icon::new(IconName::Minus).with_size(button_size))
                })
            })
            .input(
                Input::new(&self.state)
                    .appearance(false)
                    .with_size(button_size)
                    .h_full()
                    .disabled(self.disabled)
                    .gap_0()
                    .rounded_none()
                    .text_align(TextAlign::Center)
                    .when_some(self.prefix, |this, prefix| this.prefix(prefix))
                    .when_some(self.suffix, |this, suffix| this.suffix(suffix)),
            )
            .when(self.stepper, |this| {
                this.increment_button(move |this| {
                    this.accessibility_label(t!("Input.Increment"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(button_foreground)
                        .hover(move |this| this.bg(button_hover))
                        .active(move |this| this.bg(button_active))
                        .when(!input_disabled, |this| {
                            this.styles(|styles| {
                                styles
                                    .disabled(|style| style.text_color(button_disabled_foreground))
                            })
                        })
                        .h_full()
                        .map(|this| match button_size {
                            Size::XSmall | Size::Small => this.min_w_6(),
                            Size::Medium | Size::Large => this.min_w_8(),
                            Size::Size(size) => this.min_w(size),
                        })
                        .rounded_tr(button_radius)
                        .rounded_br(button_radius)
                        .child(Icon::new(IconName::Plus).with_size(button_size))
                })
            });

        // The visual frame wraps the complete spinbutton. BaseNumberInput routes
        // application children into its text slot, so putting the ring on that
        // element would incorrectly surround only the editable middle region.
        div()
            .flex_1()
            .input_h(self.size)
            .rounded(cx.theme().radius)
            .when(self.appearance, |this| {
                this.bg(bg)
                    .border_1()
                    .border_color(border_color)
                    .when(focused, |this| {
                        this.border_1().border_color(cx.theme().ring)
                    })
            })
            .refine_style(&self.style)
            .when(self.disabled, |this| this.opacity(0.5))
            .child(content)
            .when(
                focused && self.appearance && self.focus_ring_enabled,
                |this| this.focus_ring_style(window, cx),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::StepAction;
    use gpui_base::step_value;

    // `test_number_step` lives in `state::tests` because `NumberStep::value`
    // now needs a `Context<InputState>` to invoke the `by_value` closure.

    #[test]
    fn test_step_value() {
        fn some(value: &str) -> Option<String> {
            Some(value.to_string())
        }

        // Step from empty value
        assert_eq!(
            step_value("", StepAction::Increment, 1., None, None),
            some("1")
        );
        assert_eq!(
            step_value("", StepAction::Decrement, 1., None, None),
            some("-1")
        );
        // Invalid intermediate values are treated as 0
        assert_eq!(
            step_value("-", StepAction::Increment, 1., None, None),
            some("1")
        );
        assert_eq!(
            step_value("1", StepAction::Increment, 1., None, None),
            some("2")
        );
        assert_eq!(
            step_value("-2", StepAction::Increment, 1., None, None),
            some("-1")
        );

        // Avoid float precision issue, e.g. 0.1 + 0.2 != 0.30000000000000004
        assert_eq!(
            step_value("0.1", StepAction::Increment, 0.2, None, None),
            some("0.3")
        );
        assert_eq!(
            step_value("0.3", StepAction::Decrement, 0.1, None, None),
            some("0.2")
        );
        // Keep the fraction digits of the current value
        assert_eq!(
            step_value("1.25", StepAction::Increment, 1., None, None),
            some("2.25")
        );

        // Incrementing an empty value steps into the range
        assert_eq!(
            step_value("", StepAction::Increment, 1., Some(10.), None),
            some("10")
        );
        // With a `min`, an empty or intermediate value has nothing to
        // decrement, so it stays as it is instead of being filled in
        assert_eq!(
            step_value("", StepAction::Decrement, 1., Some(10.), None),
            None
        );
        assert_eq!(
            step_value("", StepAction::Decrement, 1., Some(-10.), None),
            None
        );
        assert_eq!(
            step_value("-", StepAction::Decrement, 1., Some(0.), None),
            None
        );
        // Clamp to min/max
        assert_eq!(
            step_value("99.5", StepAction::Increment, 1., None, Some(100.)),
            some("100.0")
        );
        assert_eq!(
            step_value("1000", StepAction::Decrement, 1., None, Some(100.)),
            some("100")
        );
        // Keep the fraction digits of the clamped bound
        assert_eq!(
            step_value("1", StepAction::Decrement, 1., Some(0.25), None),
            some("0.25")
        );

        // Stepping must move the value in the pressed direction:
        // no-op at the boundary
        assert_eq!(
            step_value("10", StepAction::Decrement, 1., Some(10.), None),
            None
        );
        assert_eq!(
            step_value("100", StepAction::Increment, 1., None, Some(100.)),
            None
        );
        // Decrement on a below-min value (or Increment on an above-max value)
        // does nothing, instead of moving the value in the opposite direction
        assert_eq!(
            step_value("5", StepAction::Decrement, 1., Some(10.), None),
            None
        );
        assert_eq!(
            step_value("1000", StepAction::Increment, 1., None, Some(100.)),
            None
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod interaction_tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, VisualTestContext};
    use gpui_base::test_support::{ElementSnapshot, find};

    struct Probe {
        state: Entity<InputState>,
        show_stepper: bool,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                NumberInput::new(&self.state).when(!self.show_stepper, |this| this.stepper(false)),
            )
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn button(cx: &mut VisualTestContext, id: &'static str) -> Option<ElementSnapshot> {
        cx.update(|window, _| find(window, &[], &id.into()))
    }

    #[gpui::test]
    fn disabling_stepper_omits_buttons_and_keeps_keyboard_stepping(cx: &mut TestAppContext) {
        use gpui::AppContext as _;

        cx.update(crate::init);
        let (probe, mut cx) = cx.add_window_view(|window, cx| Probe {
            state: cx.new(|cx| InputState::new(window, cx).default_value("3")),
            show_stepper: true,
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());
        draw(&mut cx);

        for id in ["decrement", "increment"] {
            assert!(
                button(&mut cx, id).is_some(),
                "{id} should exist by default"
            );
        }

        probe.update(cx, |probe, cx| {
            probe.show_stepper = false;
            cx.notify();
        });
        draw(&mut cx);

        for id in ["decrement", "increment"] {
            assert!(
                button(&mut cx, id).is_none(),
                "{id} should not be constructed"
            );
        }

        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.simulate_keystrokes("up");
        draw(&mut cx);
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "4"
        );
    }

    /// A step button that cannot move the value is disabled, and follows the
    /// value and the range as they change.
    #[gpui::test]
    fn step_buttons_disable_at_bounds(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, Modifiers, MouseButton};
        use std::{cell::Cell, rc::Rc};

        fn disabled(cx: &mut VisualTestContext, id: &'static str) -> bool {
            button(cx, id).unwrap().disabled() == Some(true)
        }
        fn click(cx: &mut VisualTestContext, id: &'static str) {
            let center = button(cx, id).unwrap().bounds().center();
            cx.simulate_mouse_move(center, None, Modifiers::default());
            cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
            draw(cx);
        }

        cx.update(crate::init);
        let (probe, mut cx) = cx.add_window_view(|window, cx| Probe {
            state: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value("10")
                    .min(0.)
                    .max(10.)
            }),
            show_stepper: true,
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());
        draw(&mut cx);

        // At `max`, only the increment button is disabled, and pressing it
        // does nothing.
        assert!(disabled(&mut cx, "increment"));
        assert!(!disabled(&mut cx, "decrement"));
        click(&mut cx, "increment");
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "10"
        );

        // Stepping down leaves the bound.
        click(&mut cx, "decrement");
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "9"
        );
        assert!(!disabled(&mut cx, "increment"));
        assert!(!disabled(&mut cx, "decrement"));

        // A value set from outside reaches `min`.
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.set_value("0", window, cx));
        });
        draw(&mut cx);
        assert!(disabled(&mut cx, "decrement"));
        assert!(!disabled(&mut cx, "increment"));

        // Moving the bounds notifies, so the buttons re-render.
        let notified = Rc::new(Cell::new(0));
        let _subscription = cx.update(|_, cx| {
            let notified = notified.clone();
            cx.observe(&state, move |_, _| notified.set(notified.get() + 1))
        });
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_min(Some(-5.), window, cx);
                state.set_max(Some(0.), window, cx);
            });
        });
        draw(&mut cx);
        assert!(notified.get() > 0);
        assert!(!disabled(&mut cx, "decrement"));
        assert!(disabled(&mut cx, "increment"));

        // Keyboard stepping updates them as well.
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.simulate_keystrokes("down down down down down");
        draw(&mut cx);
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "-5"
        );
        assert!(disabled(&mut cx, "decrement"));
        assert!(!disabled(&mut cx, "increment"));
    }

    /// With a `min`, an empty value has nothing to decrement: the decrement
    /// button is disabled and neither it nor the down arrow fills in a value.
    /// Incrementing still starts the value, and without a `min` an empty value
    /// steps down as before.
    #[gpui::test]
    fn empty_value_with_min_cannot_be_decremented(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, Modifiers, MouseButton};

        fn disabled(cx: &mut VisualTestContext, id: &'static str) -> bool {
            button(cx, id).unwrap().disabled() == Some(true)
        }
        fn click(cx: &mut VisualTestContext, id: &'static str) {
            let center = button(cx, id).unwrap().bounds().center();
            cx.simulate_mouse_move(center, None, Modifiers::default());
            cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
            draw(cx);
        }
        fn value(cx: &mut VisualTestContext, state: &Entity<InputState>) -> String {
            state.read_with(cx, |state, _| state.value().to_string())
        }

        cx.update(crate::init);
        let (probe, mut cx) = cx.add_window_view(|window, cx| Probe {
            state: cx.new(|cx| InputState::new(window, cx).min(0.)),
            show_stepper: true,
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());
        draw(&mut cx);

        assert!(disabled(&mut cx, "decrement"));
        assert!(!disabled(&mut cx, "increment"));
        click(&mut cx, "decrement");
        assert_eq!(value(&mut cx, &state), "");

        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.simulate_keystrokes("down");
        draw(&mut cx);
        assert_eq!(value(&mut cx, &state), "");

        click(&mut cx, "increment");
        assert_eq!(value(&mut cx, &state), "1");
        assert!(!disabled(&mut cx, "decrement"));

        // Clearing the value disables the decrement button again.
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.set_value("", window, cx));
        });
        draw(&mut cx);
        assert!(disabled(&mut cx, "decrement"));

        // Without a `min`, an empty value steps down as before.
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.set_min(None, window, cx));
        });
        draw(&mut cx);
        assert!(!disabled(&mut cx, "decrement"));
        click(&mut cx, "decrement");
        assert_eq!(value(&mut cx, &state), "-1");
    }

    /// The frame does not track the editor's focus handle (#3873: two painted
    /// elements tracking one focused handle both claim accessibility focus
    /// and abort debug builds), so a step button press must still leave the
    /// editor focused, step once, and keep arrow keys stepping.
    #[gpui::test]
    fn step_button_keeps_editor_focused_and_arrows_step(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, Modifiers, MouseButton};

        cx.update(crate::init);
        let (probe, mut cx) = cx.add_window_view(|window, cx| Probe {
            state: cx.new(|cx| InputState::new(window, cx).default_value("3")),
            show_stepper: true,
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
        });
        draw(&mut cx);

        let center = button(&mut cx, "increment").unwrap().bounds().center();
        cx.simulate_mouse_move(center, None, Modifiers::default());
        cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| {
            assert!(
                state.read(cx).focus_handle(cx).is_focused(window),
                "pressing the step button moved focus off the editor"
            );
        });
        cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
        draw(&mut cx);
        cx.update(|window, cx| {
            assert!(state.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(state.read(cx).value(), "4");
        });

        cx.simulate_keystrokes("up up down");
        draw(&mut cx);
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "5"
        );
    }

    /// The placeholder of the element is the one the input shows, and leaving
    /// it out keeps the one of the state.
    #[gpui::test]
    fn the_placeholder_reaches_the_input(cx: &mut TestAppContext) {
        use gpui::AppContext as _;

        struct Placeholders {
            named: Entity<InputState>,
            plain: Entity<InputState>,
        }

        impl Render for Placeholders {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .child(NumberInput::new(&self.named).placeholder("Enter a number"))
                    .child(NumberInput::new(&self.plain))
            }
        }

        cx.update(crate::init);
        let (view, mut cx) = cx.add_window_view(|window, cx| Placeholders {
            named: cx.new(|cx| InputState::new(window, cx)),
            plain: cx.new(|cx| InputState::new(window, cx).placeholder("From the state")),
        });
        draw(&mut cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            let placeholder =
                |state: &Entity<InputState>| state.read(cx).presentation().placeholder().clone();
            assert_eq!(placeholder(&view.named), "Enter a number");
            assert_eq!(placeholder(&view.plain), "From the state");
        });
    }
}
