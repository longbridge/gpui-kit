use std::{cell::Cell, rc::Rc};

use gpui::{
    Context, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, Render, VisualTestContext, Window,
};

use super::{Stepper, StepperItem};

struct Harness {
    clicks: Rc<Cell<usize>>,
    disabled: bool,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let clicks = self.clicks.clone();
        Stepper::new("stepper")
            .disabled(self.disabled)
            .items([StepperItem::new(), StepperItem::new()])
            .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
    }
}

fn harness(
    cx: &mut gpui::TestAppContext,
    disabled: bool,
) -> (Rc<Cell<usize>>, &mut VisualTestContext) {
    cx.update(|cx| crate::init(cx));
    let clicks = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view({
        let clicks = clicks.clone();
        move |_, _| Harness { clicks, disabled }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (clicks, cx)
}

/// Press and release `key` on the focused element. `dispatch_keystroke` only
/// sends the key down event, and a button-like element activates on the release.
fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
}

/// A step trigger is a keyboard focus stop: Tab reaches it and Enter or Space
/// activates it exactly once each, like a click.
#[gpui::test]
fn a_stepper_trigger_is_a_keyboard_focus_stop(cx: &mut gpui::TestAppContext) {
    let (clicks, cx) = harness(cx, false);

    cx.update(|window, cx| window.focus_next(cx));
    cx.update(|window, cx| {
        assert!(window.focused(cx).is_some());
        // The focused element binds Enter/Space while it is painted, so the
        // frame after the focus change has to be drawn before the keys arrive.
        window.draw(cx).clear(cx);
    });

    press(cx, "enter");
    press(cx, "space");
    assert_eq!(clicks.get(), 2);
}

/// A disabled stepper's triggers are skipped by Tab and stay inert.
#[gpui::test]
fn a_disabled_stepper_trigger_is_not_a_keyboard_focus_stop(cx: &mut gpui::TestAppContext) {
    let (clicks, cx) = harness(cx, true);

    cx.update(|window, cx| window.focus_next(cx));
    cx.update(|window, cx| assert!(window.focused(cx).is_none()));

    press(cx, "enter");
    press(cx, "space");
    assert_eq!(clicks.get(), 0);
}

/// Keyboard focus is visible, while focus from a pointer draws no ring.
#[gpui::test]
fn a_keyboard_focused_stepper_trigger_shows_a_focus_ring(cx: &mut gpui::TestAppContext) {
    let (_, cx) = harness(cx, false);

    cx.update(|window, cx| window.focus_next(cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("focus-ring").is_none(),
        "focus from a pointer must not draw a ring"
    );

    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| window.focus_next(cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("focus-ring").is_some(),
        "keyboard focus must be visible"
    );
}
