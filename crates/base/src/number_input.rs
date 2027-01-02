use crate::input::{InputState, MaskPattern};
use std::{borrow::Cow, rc::Rc};

use gpui::{
    Action, AnyElement, App, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    KeyBinding, MouseButton, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, Window, actions, div,
    prelude::FluentBuilder as _,
};

use crate::{Button, InputBase, StyledExt as _};

actions!(number_input, [Increment, Decrement]);

/// Take [`PAGE_STEPS`] steps at once.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = number_input, no_json)]
struct StepPage(StepAction);

const CONTEXT: &str = "NumberInput";

/// Steps Page Up and Page Down take, as on a slider.
const PAGE_STEPS: usize = 10;

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", Increment, Some(CONTEXT)),
        KeyBinding::new("down", Decrement, Some(CONTEXT)),
        KeyBinding::new("pageup", StepPage(StepAction::Increment), Some(CONTEXT)),
        KeyBinding::new("pagedown", StepPage(StepAction::Decrement), Some(CONTEXT)),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepAction {
    Decrement,
    Increment,
}

/// Strategy used by numeric editors when stepping their value.
#[derive(Clone)]
pub enum NumberStep {
    Fixed(f64),
    ByValue(Rc<dyn Fn(f64, StepAction, &mut gpui::App) -> f64>),
}

impl NumberStep {
    pub fn by_value(f: impl Fn(f64, StepAction, &mut gpui::App) -> f64 + 'static) -> Self {
        Self::ByValue(Rc::new(f))
    }

    pub(crate) fn value(&self, current: f64, action: StepAction, cx: &mut gpui::App) -> f64 {
        match self {
            Self::Fixed(step) => *step,
            Self::ByValue(f) => f(current, action, cx),
        }
    }
}

impl From<f64> for NumberStep {
    fn from(step: f64) -> Self {
        Self::Fixed(step)
    }
}

#[derive(Clone)]
pub enum NumberInputEvent {
    Step(StepAction),
}
impl EventEmitter<NumberInputEvent> for InputState {}

impl InputState {
    /// Apply `steps` number-input steps as one edit, or emit as many step events when
    /// stepping is caller-controlled.
    ///
    /// The steps stop at the last value the range and the validation accept.
    fn apply_number_steps(
        &mut self,
        action: StepAction,
        steps: usize,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        if let Some(step) = self.number_step.clone() {
            let mut value = self.unmask_value().to_string();
            let mut moved = false;
            let mut rejected = false;
            for _ in 0..steps {
                let current = value.trim().parse::<f64>().unwrap_or(0.);
                let step = step.value(current, action, cx);
                let Some(new_value) =
                    step_value(&value, action, step, self.number_min, self.number_max)
                else {
                    break;
                };
                if !self.is_valid_input(&new_value, cx) {
                    rejected = true;
                    break;
                }
                value = new_value;
                moved = true;
            }
            if moved {
                let range = self.range_to_utf16(&(0..self.value().len()));
                self.replace_text_in_range_silent(Some(range), &value, window, cx);
            }
            if moved || !rejected {
                return;
            }
        }
        for _ in 0..steps {
            cx.emit(NumberInputEvent::Step(action));
        }
    }

    /// The value as a number, read past a thousands-separator mask, as stepping does.
    fn number(&self) -> Option<f64> {
        let mut chunks = self.text().chunks();
        // A number is short, so its text is in one piece and needs no copy.
        let text = match (chunks.next(), chunks.next()) {
            (Some(text), None) => Cow::Borrowed(text),
            _ => Cow::Owned(self.text().to_string()),
        };
        match &self.mask_pattern {
            // This mask adds nothing to the text.
            MaskPattern::Number {
                separator: None, ..
            } => text.trim().parse().ok(),
            mask => mask.unmask(&text).trim().parse().ok(),
        }
    }
}

/// Whether `value` sits at or past `bound` in `action`'s direction.
///
/// An empty or unparsable value has nothing to decrement, so it is at the
/// `min`; incrementing it starts the value inside the range (see
/// [`step_value`]).
fn is_at_bound(value: Option<f64>, action: StepAction, bound: f64) -> bool {
    let Some(value) = value else {
        return action == StepAction::Decrement;
    };
    match action {
        StepAction::Increment => value >= bound,
        StepAction::Decrement => value <= bound,
    }
}

type StepHandler = Rc<dyn Fn(StepAction, &mut Window, &mut App)>;
type ButtonDecorator = Box<dyn FnOnce(Button) -> Button>;

/// Who takes the steps: the caller's handler or the input state.
#[derive(Clone)]
enum Stepper {
    Handler(StepHandler),
    State(Rc<Entity<InputState>>),
}

impl Stepper {
    fn step(&self, action: StepAction, steps: usize, window: &mut Window, cx: &mut App) {
        match self {
            Self::Handler(on_step) => {
                for _ in 0..steps {
                    on_step(action, window, cx);
                }
            }
            Self::State(state) => state.update(cx, |state, cx| {
                state.focus(window, cx);
                state.apply_number_steps(action, steps, window, cx);
            }),
        }
    }
}

/// An unstyled spinbutton root composed from the foundational [`InputBase`] frame.
#[derive(IntoElement)]
pub struct NumberInput {
    style: StyleRefinement,
    children: Vec<AnyElement>,
    disabled: bool,
    state: Entity<InputState>,
    on_step: Option<StepHandler>,
    decrement_button: Option<ButtonDecorator>,
    increment_button: Option<ButtonDecorator>,
    stepper: bool,
    input: Option<AnyElement>,
    controls_right: bool,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
}

/// The built-in text region of a [`NumberInput`].
///
/// Applications provide the editor itself as a child and can style this region
/// without having to recreate the number input's fixed three-part structure.
#[derive(IntoElement)]
pub struct NumberInputText {
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl NumberInputText {
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }
}

impl Default for NumberInputText {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for NumberInputText {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for NumberInputText {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for NumberInputText {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        gpui::div()
            .min_w_0()
            .flex_1()
            .children(self.children)
            .refine_style(&self.style)
    }
}

impl NumberInput {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            style: StyleRefinement::default(),
            children: Vec::new(),
            disabled: false,
            state: state.clone(),
            on_step: None,
            decrement_button: None,
            increment_button: None,
            stepper: true,
            input: None,
            controls_right: false,
            accessibility_label: None,
            accessibility_id: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Handle the steps instead of the input state. Page Up and Page Down call
    /// `handler` once for each of the ten steps they take, so it must read the
    /// current value on each call.
    pub fn on_step(
        mut self,
        handler: impl Fn(StepAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_step = Some(Rc::new(handler));
        self
    }

    /// Decorate the built-in decrement button with application-owned content and styles.
    pub fn decrement_button(mut self, decorate: impl FnOnce(Button) -> Button + 'static) -> Self {
        self.decrement_button = Some(Box::new(decorate));
        self
    }

    /// Decorate the built-in increment button with application-owned content and styles.
    pub fn increment_button(mut self, decorate: impl FnOnce(Button) -> Button + 'static) -> Self {
        self.increment_button = Some(Box::new(decorate));
        self
    }

    /// Set whether the increment and decrement buttons are rendered.
    ///
    /// The buttons are rendered by default. Up, Down, Page Up and Page Down
    /// keys continue to step the value when they are omitted.
    pub fn stepper(mut self, stepper: bool) -> Self {
        self.stepper = stepper;
        self
    }

    /// Decorate the built-in text region with an editor, adornments, and styles.
    pub fn input(mut self, input: impl IntoElement) -> Self {
        self.input = Some(input.into_any_element());
        self
    }

    /// Stack both step buttons on the right side of the text region.
    pub fn controls_right(mut self) -> Self {
        self.controls_right = true;
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Sets the name exposed to accessibility clients.
    ///
    /// A number input has no visible text of its own to be named by, so set
    /// this unless the input is named some other way.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }
}

impl Styled for NumberInput {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for NumberInput {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for NumberInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let disabled = self.disabled;
        let controls_right = self.controls_right;
        let state = Rc::new(self.state);
        let stepper = match self.on_step {
            Some(on_step) => Stepper::Handler(on_step),
            None => Stepper::State(state.clone()),
        };
        // A step computed from the value has no single size to report, and a
        // step that cannot move the value is not reported either.
        let (value, min, max, step, unmasked) = {
            let state = state.read(cx);
            let step = match &state.number_step {
                Some(NumberStep::Fixed(step)) if step.is_finite() && *step > 0. => Some(*step),
                _ => None,
            };
            (
                state.number(),
                state.number_min,
                state.number_max,
                step,
                matches!(state.mask_pattern, MaskPattern::None),
            )
        };
        if unmasked {
            state.update(cx, |state, _| state.ensure_number_mask());
        }
        // A step button that cannot move the value is disabled, so it does not
        // look pressable at the `min`/`max` bound.
        let at_bound = |action, bound: Option<f64>| {
            disabled || bound.is_some_and(|bound| is_at_bound(value, action, bound))
        };
        let decrement_disabled = at_bound(StepAction::Decrement, min);
        let increment_disabled = at_bound(StepAction::Increment, max);
        let decrement_button = self.stepper.then(|| {
            self.decrement_button.map_or_else(
                || Button::new("decrement"),
                |decorate| decorate(Button::new("decrement")),
            )
        });
        let increment_button = self.stepper.then(|| {
            self.increment_button.map_or_else(
                || Button::new("increment"),
                |decorate| decorate(Button::new("increment")),
            )
        });
        let text = NumberInputText::new().children(self.input);

        let decrement_button = decrement_button.map(|button| {
            // Stepping is driven from the focused editor, so the buttons never
            // take focus themselves; otherwise every press would pull the focus
            // ring off the frame and hand it straight back.
            button
                .when(controls_right, |this| this.flex_1().min_h_0())
                .when(!controls_right, |this| this.flex_none())
                .focusable(false)
                .disabled(decrement_disabled)
                .on_click({
                    let stepper = stepper.clone();
                    move |_, window, cx| {
                        stepper.step(StepAction::Decrement, 1, window, cx);
                    }
                })
        });
        let increment_button = increment_button.map(|button| {
            button
                .when(controls_right, |this| this.flex_1().min_h_0())
                .when(!controls_right, |this| this.flex_none())
                .focusable(false)
                .disabled(increment_disabled)
                .on_click({
                    let stepper = stepper.clone();
                    move |_, window, cx| {
                        stepper.step(StepAction::Increment, 1, window, cx);
                    }
                })
        });

        let content = if controls_right {
            div()
                .flex()
                .items_center()
                .size_full()
                .child(text.children(self.children))
                .when_some(
                    self.stepper.then(|| {
                        div()
                            .h_full()
                            .flex()
                            .flex_col()
                            .when_some(increment_button, |this, button| this.child(button))
                            .when_some(decrement_button, |this, button| this.child(button))
                    }),
                    |this, buttons| this.child(buttons),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .size_full()
                .when_some(decrement_button, |this, button| this.child(button))
                .child(text.children(self.children))
                .when_some(increment_button, |this, button| this.child(button))
                .into_any_element()
        };

        InputBase::new(("number-input", state.entity_id()))
            // The editor rendered below owns the state's focus handle. Tracking it
            // here as well would make two painted elements claim accessibility
            // focus in one frame (#3873); the key context above still receives
            // the editor's step keys, so clicks on the frame hand focus over.
            .on_mouse_down(MouseButton::Left, {
                let state = state.clone();
                move |_, window, cx| {
                    if !window.default_prevented() {
                        state.update(cx, |state, cx| state.focus(window, cx));
                        window.prevent_default();
                    }
                }
            })
            .flex()
            .items_center()
            .disabled(disabled)
            .role(Role::SpinButton)
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            .when_some(value, |this, value| this.aria_numeric_value(value))
            .when_some(min, |this, min| this.aria_min_numeric_value(min))
            .when_some(max, |this, max| this.aria_max_numeric_value(max))
            .when_some(step, |this, step| this.aria_numeric_value_step(step))
            .key_context(CONTEXT)
            // Without the listeners the keys of a disabled input go on to the page.
            .when(!disabled, |this| {
                this.on_action({
                    let stepper = stepper.clone();
                    move |_: &Increment, window, cx| {
                        stepper.step(StepAction::Increment, 1, window, cx);
                    }
                })
                .on_action({
                    let stepper = stepper.clone();
                    move |_: &Decrement, window, cx| {
                        stepper.step(StepAction::Decrement, 1, window, cx);
                    }
                })
                .on_action(move |page: &StepPage, window, cx| {
                    stepper.step(page.0, PAGE_STEPS, window, cx);
                })
            })
            .child(content)
            .refine_style(&self.style)
            .render(window, cx)
    }
}

/// Step a numeric string while preserving decimal precision and range direction.
///
/// Returns `None` when the step cannot move the value: at or past the bound in
/// the pressed direction, or decrementing an empty or unparsable value while a
/// `min` is set.
pub fn step_value(
    value: &str,
    action: StepAction,
    step: f64,
    min: Option<f64>,
    max: Option<f64>,
) -> Option<String> {
    /// The digits after the decimal point; the spaces around a typed value
    /// are not digits.
    fn fraction_digits(value: &str) -> usize {
        value.split('.').nth(1).map_or(0, |fraction| {
            fraction.chars().take_while(char::is_ascii_digit).count()
        })
    }

    let current = value.trim().parse::<f64>().ok();
    if current.is_none() && action == StepAction::Decrement && min.is_some() {
        return None;
    }
    let delta = match action {
        StepAction::Increment => step,
        StepAction::Decrement => -step,
    };
    let mut new_value = current.unwrap_or(0.) + delta;
    let mut digits = fraction_digits(value).max(fraction_digits(&step.to_string()));
    // The exponent can move the decimal point past the typed digits, as in 1e-3.
    // If the input rounded away entirely, those extra places would only pad the step.
    if value.contains(['e', 'E'])
        && new_value != delta
        && let Some(current) = current
    {
        digits = digits.max(fraction_digits(&current.to_string()));
    }
    if let Some(min) = min
        && new_value < min
    {
        new_value = min;
        digits = digits.max(fraction_digits(&min.to_string()));
    }
    if let Some(max) = max
        && new_value > max
    {
        new_value = max;
        digits = digits.max(fraction_digits(&max.to_string()));
    }

    if let Some(current) = current {
        let moved = match action {
            StepAction::Increment => new_value > current,
            StepAction::Decrement => new_value < current,
        };
        if !moved {
            return None;
        }
    }

    Some(format!("{new_value:.digits$}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::theme::Theme;
    use gpui::Focusable as _;
    use gpui::{
        AppContext as _, Context, Element as _, Entity, Modifiers, MouseButton, Render,
        TestAppContext, VisualTestContext, accesskit, point, px,
    };

    struct StepperHarness {
        state: Entity<InputState>,
    }

    impl Render for StepperHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            NumberInput::new(&self.state)
                .w(px(120.))
                .h(px(20.))
                .decrement_button(|button| button.w(px(20.)).h_full())
                .input(div().size_full())
                .increment_button(|button| button.w(px(20.)).h_full())
        }
    }

    /// Pressing a step button must not move focus off the editor, not even for
    /// the press itself: the frame draws a focus ring, so a focus round-trip
    /// makes it flicker on every click.
    #[gpui::test]
    fn pressing_a_step_button_never_takes_focus_off_the_editor(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let created_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), {
                let created_slot = created_slot.clone();
                move |window, cx| {
                    cx.set_global(Theme::default());
                    let state = cx.new(|cx| InputState::new(window, cx).step(1.));
                    *created_slot.borrow_mut() = Some(state.clone());
                    cx.new(|_| StepperHarness { state })
                }
            })
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let created = created_slot.take();
        let state = created.unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);

        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
            window.draw(cx).clear(cx);
        });
        cx.update(|window, cx| {
            assert!(
                state.read(cx).focus_handle(cx).is_focused(window),
                "the editor should start focused"
            );
        });

        // The decrement button sits at the left edge of the control.
        cx.simulate_mouse_move(
            point(px(10.), px(10.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_event(gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(10.), px(10.)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });

        cx.update(|window, cx| {
            assert!(
                state.read(cx).focus_handle(cx).is_focused(window),
                "pressing the step button pulled focus off the editor"
            );
        });

        cx.simulate_event(gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(10.), px(10.)),
            modifiers: Modifiers::default(),
            click_count: 1,
        });

        cx.update(|window, cx| {
            assert!(
                state.read(cx).focus_handle(cx).is_focused(window),
                "releasing the step button left focus off the editor"
            );
        });
    }

    #[gpui::test]
    fn projects_the_value_range_and_step_to_accessibility(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            cx.set_global(Theme::default());
            let render_node = |state: &Entity<InputState>, window: &mut Window, cx: &mut App| {
                let mut node = accesskit::Node::new(Role::SpinButton);
                NumberInput::new(state)
                    .accessibility_id("cart.quantity")
                    .render(window, cx)
                    .into_element()
                    .write_a11y_info(&mut node);
                node
            };

            let state = cx.new(|cx| InputState::new(window, cx).min(0.).max(10.).step(2.));
            state.update(cx, |state, cx| state.set_value("4", window, cx));
            let node = render_node(&state, window, cx);
            assert_eq!(node.numeric_value(), Some(4.));
            assert_eq!(node.min_numeric_value(), Some(0.));
            assert_eq!(node.max_numeric_value(), Some(10.));
            assert_eq!(node.numeric_value_step(), Some(2.));
            assert_eq!(node.author_id(), Some("cart.quantity"));

            // No bounds are reported where none are set, and no step where it
            // depends on the value.
            let state = cx.new(|cx| InputState::new(window, cx).step_by(|_, _, _| 1.));
            let node = render_node(&state, window, cx);
            assert_eq!(node.min_numeric_value(), None);
            assert_eq!(node.max_numeric_value(), None);
            assert_eq!(node.numeric_value_step(), None);

            // A step that cannot move the value is not reported, and a step
            // set after construction is.
            let state = cx.new(|cx| InputState::new(window, cx).step(0.));
            let node = render_node(&state, window, cx);
            assert_eq!(node.numeric_value_step(), None);
            state.update(cx, |state, cx| {
                state.set_step(NumberStep::Fixed(0.5), window, cx)
            });
            let node = render_node(&state, window, cx);
            assert_eq!(node.numeric_value_step(), Some(0.5));

            // A thousands-separator mask still reports the number it shows.
            let state = cx.new(|cx| {
                InputState::new(window, cx).mask_pattern(crate::input::MaskPattern::Number {
                    separator: Some(','),
                    fraction: Some(2),
                })
            });
            state.update(cx, |state, cx| state.set_value("1234.56", window, cx));
            assert_eq!(state.read(cx).value(), "1,234.56");
            let node = render_node(&state, window, cx);
            assert_eq!(node.numeric_value(), Some(1234.56));
        });
    }

    struct KeyboardHarness {
        state: Entity<InputState>,
        on_step: Option<StepHandler>,
        disabled: bool,
    }

    impl Render for KeyboardHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            NumberInput::new(&self.state)
                .w(px(120.))
                .h(px(20.))
                .disabled(self.disabled)
                .input(crate::input::Input::new(&self.state))
                .when_some(self.on_step.clone(), |this, on_step| {
                    this.on_step(move |action, window, cx| on_step(action, window, cx))
                })
        }
    }

    /// A focused number input around the editor, whose own Page Up and Page Down
    /// must not keep the keys from the frame.
    fn keyboard_harness<'a>(
        cx: &'a mut TestAppContext,
        value: &'static str,
        configure: impl FnOnce(InputState) -> InputState + 'static,
    ) -> (Entity<KeyboardHarness>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(Theme::default());
        });
        let (harness, cx) = cx.add_window_view(move |window, cx| {
            let state = cx.new(|cx| configure(InputState::new(window, cx)));
            state.update(cx, |state, cx| {
                state.set_value(value, window, cx);
                state.focus(window, cx);
            });
            KeyboardHarness {
                state,
                on_step: None,
                disabled: false,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (harness, cx)
    }

    fn value_after(
        harness: &Entity<KeyboardHarness>,
        keys: &str,
        cx: &mut VisualTestContext,
    ) -> String {
        cx.simulate_keystrokes(keys);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        harness.read_with(cx, |harness, cx| {
            harness.state.read(cx).unmask_value().to_string()
        })
    }

    #[gpui::test]
    fn page_keys_take_ten_steps_within_the_range(cx: &mut TestAppContext) {
        let (harness, cx) = keyboard_harness(cx, "50", |state| state.step(2.).min(0.).max(100.));

        assert_eq!(value_after(&harness, "pageup", cx), "70");
        assert_eq!(value_after(&harness, "pagedown", cx), "50");
        assert_eq!(value_after(&harness, "up", cx), "52");
        assert_eq!(value_after(&harness, "pageup pageup pageup", cx), "100");
        assert_eq!(value_after(&harness, "pageup", cx), "100");
        assert_eq!(value_after(&harness, "pagedown down", cx), "78");
        assert_eq!(value_after(&harness, "pagedown pagedown", cx), "38");
        assert_eq!(value_after(&harness, "pagedown pagedown", cx), "0");
        assert_eq!(value_after(&harness, "pagedown", cx), "0");

        harness.update(cx, |harness, cx| {
            harness.disabled = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(value_after(&harness, "pageup", cx), "0");
    }

    #[gpui::test]
    fn a_page_key_keeps_the_precision_and_is_one_change(cx: &mut TestAppContext) {
        let (harness, cx) = keyboard_harness(cx, "0", |state| state.step(0.07));
        let changes = Rc::new(std::cell::Cell::new(0));
        let state = harness.read_with(cx, |harness, _| harness.state.clone());
        let _subscription = cx.update(|_, cx| {
            let changes = changes.clone();
            cx.subscribe(&state, move |_, event: &crate::input::InputEvent, _| {
                if matches!(event, crate::input::InputEvent::Change) {
                    changes.set(changes.get() + 1);
                }
            })
        });

        assert_eq!(value_after(&harness, "pageup", cx), "0.70");
        assert_eq!(changes.get(), 1);
    }

    #[gpui::test]
    fn a_page_key_follows_a_step_that_varies_with_the_value(cx: &mut TestAppContext) {
        let (harness, cx) = keyboard_harness(cx, "5", |state| {
            state.step_by(|value, _, _| if value < 10. { 1. } else { 10. })
        });

        // Five steps of 1 up to 10, then five of 10.
        assert_eq!(value_after(&harness, "pageup", cx), "60");
    }

    #[gpui::test]
    fn a_page_key_stops_at_the_last_valid_value(cx: &mut TestAppContext) {
        let (harness, cx) = keyboard_harness(cx, "5", |state| {
            state.validate(|value, _| value.parse::<f64>().is_ok_and(|value| value <= 8.))
        });

        assert_eq!(value_after(&harness, "pageup", cx), "8");
    }

    #[gpui::test]
    fn a_page_key_hands_ten_steps_to_a_caller_that_steps(cx: &mut TestAppContext) {
        let (harness, cx) = keyboard_harness(cx, "5", |state| state);
        let state = harness.read_with(cx, |harness, _| harness.state.clone());

        // Without a step the input only reports the steps.
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let _subscription = cx.update(|window, cx| {
            state.update(cx, |state, cx| state.set_step(None, window, cx));
            let events = events.clone();
            cx.subscribe(&state, move |_, event: &NumberInputEvent, _| {
                let NumberInputEvent::Step(action) = event;
                events.borrow_mut().push(*action);
            })
        });
        assert_eq!(value_after(&harness, "pageup", cx), "5");
        assert_eq!(events.take(), [StepAction::Increment; 10]);

        // An `on_step` handler is called instead.
        let calls = Rc::new(std::cell::RefCell::new(Vec::new()));
        harness.update(cx, |harness, cx| {
            let calls = calls.clone();
            harness.on_step = Some(Rc::new(move |action, _, _| calls.borrow_mut().push(action)));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(value_after(&harness, "pagedown", cx), "5");
        assert_eq!(calls.take(), [StepAction::Decrement; 10]);
        assert!(events.take().is_empty());
    }

    #[test]
    fn stepping_preserves_fractions_written_with_an_exponent() {
        assert_eq!(
            step_value("1e-3", StepAction::Increment, 1., None, None).as_deref(),
            Some("1.001")
        );
        assert_eq!(
            step_value("1.25E-2", StepAction::Decrement, 0.01, None, None).as_deref(),
            Some("0.0025")
        );
    }

    #[test]
    fn stepping_does_not_pad_the_result_when_the_input_rounds_away() {
        assert_eq!(
            step_value("1e-20", StepAction::Increment, 1., None, None).as_deref(),
            Some("1")
        );
        assert_eq!(
            step_value("1e-20", StepAction::Decrement, 0.5, None, None).as_deref(),
            Some("-0.5")
        );
    }

    #[test]
    fn stepping_preserves_precision_and_directional_bounds() {
        assert_eq!(
            step_value("0.1", StepAction::Increment, 0.2, None, None).as_deref(),
            Some("0.3")
        );
        assert_eq!(
            step_value("10", StepAction::Decrement, 1., Some(10.), None),
            None
        );
        assert_eq!(
            step_value("99.5", StepAction::Increment, 1., None, Some(100.)).as_deref(),
            Some("100.0")
        );
        assert_eq!(
            step_value("10", StepAction::Increment, 1., None, Some(10.)),
            None
        );
        assert_eq!(
            step_value("5", StepAction::Decrement, 10., Some(0.), None).as_deref(),
            Some("0")
        );
        // Spaces around the typed value do not add fraction digits.
        assert_eq!(
            step_value(" 1.5 ", StepAction::Increment, 1., None, None).as_deref(),
            Some("2.5")
        );
    }

    #[test]
    fn step_is_at_bound_when_it_cannot_move_the_value() {
        let at_bound = |value: &str, action, bound| is_at_bound(value.parse().ok(), action, bound);

        // At or past the bound on the pressed side.
        assert!(at_bound("10", StepAction::Increment, 10.));
        assert!(at_bound("10.0", StepAction::Increment, 10.));
        assert!(at_bound("1000", StepAction::Increment, 10.));
        assert!(at_bound("0", StepAction::Decrement, 0.));
        assert!(at_bound("-5", StepAction::Decrement, 0.));

        // Inside the range, or out of range on the other side.
        assert!(!at_bound("9.5", StepAction::Increment, 10.));
        assert!(!at_bound("0.1", StepAction::Decrement, 0.));
        assert!(!at_bound("1000", StepAction::Decrement, 10.));

        // Incrementing an empty or intermediate value moves into the range,
        // but with a `min` there is nothing to decrement.
        assert!(!at_bound("", StepAction::Increment, 0.));
        assert!(!at_bound("-", StepAction::Increment, 0.));
        assert!(at_bound("", StepAction::Decrement, 0.));
        assert!(at_bound("-", StepAction::Decrement, -10.));
    }
}
