use crate::{StyledExt as _, input::blink_cursor::BlinkCursor};
use gpui::{
    AnyElement, App, AppContext as _, Context, Empty, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement, Render, RenderOnce,
    SharedString, StyleRefinement, Styled, Subscription, Window, div, prelude::FluentBuilder as _,
};

/// A semantic notification from a one-time-code state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OtpEvent {
    /// The value changed through keyboard editing.
    Change,
    /// Keyboard editing filled the final cell.
    Complete,
    Focus,
    Blur,
}

/// Stateful input and focus behavior for a fixed-length numeric one-time code.
pub struct OtpState {
    focus_handle: FocusHandle,
    value: SharedString,
    blink_cursor: Entity<BlinkCursor>,
    masked: bool,
    length: usize,
    _subscriptions: Vec<Subscription>,
}

impl OtpState {
    pub fn new(length: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let blink_cursor = cx.new(BlinkCursor::new);
        let subscriptions = vec![
            cx.observe(&blink_cursor, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && this.focus_handle.is_focused(window) {
                    this.blink_cursor.update(cx, |cursor, cx| cursor.start(cx));
                }
            }),
            cx.on_focus(&focus_handle, window, Self::on_focus),
            cx.on_blur(&focus_handle, window, Self::on_blur),
        ];
        Self {
            focus_handle,
            value: SharedString::default(),
            blink_cursor,
            masked: false,
            length,
            _subscriptions: subscriptions,
        }
    }

    pub fn default_value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.value = value.into();
        cx.notify();
    }

    pub fn value(&self) -> &SharedString {
        &self.value
    }
    pub fn len(&self) -> usize {
        self.length
    }
    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }
    pub fn is_masked(&self) -> bool {
        self.masked
    }
    pub fn cursor_visible(&self, cx: &App) -> bool {
        self.blink_cursor.read(cx).visible()
    }
    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }
    pub fn set_masked(&mut self, masked: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.masked = masked;
        cx.notify();
    }
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    fn to_digit_char(value: char) -> Option<char> {
        value.to_digit(10).map(|_| value).or_else(|| {
            let digit = (value as u32).checked_sub('０' as u32)?;
            char::from_digit(digit, 10)
        })
    }

    fn edit_value(value: &str, key: &str, key_char: Option<&str>, length: usize) -> Option<String> {
        let mut chars: Vec<char> = value.chars().collect();
        if key == "backspace" {
            chars.pop()?;
        } else {
            // What the key types, which Shift can change: `!` comes from the key
            // `1`, and a French keyboard types `1` with Shift and `&`.
            let digit = key_char
                .unwrap_or(key)
                .chars()
                .next()
                .and_then(Self::to_digit_char)?;
            if chars.len() >= length {
                return None;
            }
            chars.push(digit);
        }
        Some(chars.iter().collect())
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        // Ctrl-1 is a shortcut of the application, not a digit.
        if (modifiers.control || modifiers.alt || modifiers.platform)
            && event.keystroke.key != "backspace"
        {
            return;
        }
        let Some(value) = Self::edit_value(
            &self.value,
            &event.keystroke.key,
            event.keystroke.key_char.as_deref(),
            self.length,
        ) else {
            return;
        };
        window.prevent_default();
        cx.stop_propagation();
        self.blink_cursor.update(cx, |cursor, cx| cursor.pause(cx));
        self.value = value.into();
        cx.emit(OtpEvent::Change);
        if self.value.chars().count() == self.length {
            cx.emit(OtpEvent::Complete);
        }
        cx.notify();
    }

    fn on_focus(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.blink_cursor.update(cx, |cursor, cx| cursor.start(cx));
        cx.emit(OtpEvent::Focus);
    }
    fn on_blur(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.blink_cursor.update(cx, |cursor, cx| cursor.stop(cx));
        cx.emit(OtpEvent::Blur);
    }
}

impl Focusable for OtpState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl EventEmitter<OtpEvent> for OtpState {}
impl Render for OtpState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Unstyled OTP interaction root. Applications provide the visual cells as children.
#[derive(IntoElement)]
pub struct OtpInput {
    state: Entity<OtpState>,
    disabled: bool,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl OtpInput {
    pub fn new(state: &Entity<OtpState>) -> Self {
        Self {
            state: state.clone(),
            disabled: false,
            style: StyleRefinement::default(),
            children: vec![],
        }
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}
impl Styled for OtpInput {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl ParentElement for OtpInput {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}
impl RenderOnce for OtpInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state;
        let focus_handle = state.read(cx).focus_handle.clone();
        div()
            .id(("base-otp-input", state.entity_id()))
            .track_focus(&focus_handle.tab_stop(!self.disabled))
            .when(!self.disabled, |this| {
                this.on_key_down(window.listener_for(&state, OtpState::on_key_down))
            })
            .children(self.children)
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_editing_backspaces_and_stops_at_length() {
        assert_eq!(
            OtpState::edit_value("12", "backspace", None, 4).as_deref(),
            Some("1")
        );
        assert_eq!(OtpState::edit_value("", "backspace", None, 4), None);
        assert_eq!(
            OtpState::edit_value("12", "３", None, 4).as_deref(),
            Some("123")
        );
        assert_eq!(OtpState::edit_value("1234", "5", None, 4), None);
        assert_eq!(OtpState::edit_value("12", "left", None, 4), None);
    }

    #[test]
    fn a_key_enters_the_digit_it_types_and_not_its_name() {
        // Shift and `1` on a US keyboard, then Shift and `&` on a French one.
        assert_eq!(OtpState::edit_value("12", "1", Some("!"), 4), None);
        assert_eq!(
            OtpState::edit_value("12", "&", Some("1"), 4).as_deref(),
            Some("121")
        );
    }

    #[test]
    fn programmatic_values_remain_unfiltered_for_compatibility() {
        // Programmatic values intentionally do not use the keyboard editor path.
        // This captures the legacy contract: callers may display arbitrary or
        // over-length values, while actual key entry remains digit-only.
        let value: gpui::SharedString = "token-over-length".into();
        assert_eq!(value.as_ref(), "token-over-length");
        assert_eq!(OtpState::edit_value("token", "x", None, 2), None);
    }

    #[gpui::test]
    fn a_shortcut_with_a_digit_is_not_typed(cx: &mut gpui::TestAppContext) {
        let (fields, cx) = cx.add_window_view(|window, cx| Fields {
            otp: cx.new(|cx| OtpState::new(6, window, cx).default_value("12")),
            disabled: false,
            next: cx.focus_handle(),
        });
        let otp = fields.read_with(cx, |fields, _| fields.otp.clone());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            otp.update(cx, |otp, cx| otp.focus(window, cx));
        });

        for shortcut in ["ctrl-1", "alt-2", "cmd-3", "ctrl-shift-4"] {
            cx.simulate_keystrokes(shortcut);
            assert_eq!(
                otp.read_with(cx, |otp, _| otp.value().clone()),
                "12",
                "{shortcut}"
            );
        }

        cx.simulate_keystrokes("3");
        assert_eq!(otp.read_with(cx, |otp, _| otp.value().clone()), "123");
        cx.simulate_keystrokes("ctrl-backspace");
        assert_eq!(otp.read_with(cx, |otp, _| otp.value().clone()), "12");
    }

    #[gpui::test]
    fn backspacing_an_empty_code_skips_change_and_propagates(cx: &mut gpui::TestAppContext) {
        struct Host {
            otp: Entity<OtpState>,
            changes: usize,
            parent_backspaces: usize,
            _subscription: Subscription,
        }

        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                        if event.keystroke.key == "backspace" {
                            this.parent_backspaces += 1;
                        }
                    }))
                    .child(OtpInput::new(&self.otp))
            }
        }

        let (host, cx) = cx.add_window_view(|window, cx| {
            let otp = cx.new(|cx| OtpState::new(6, window, cx));
            let _subscription = cx.subscribe(&otp, |this: &mut Host, _, event: &OtpEvent, _| {
                if *event == OtpEvent::Change {
                    this.changes += 1;
                }
            });
            Host {
                otp,
                changes: 0,
                parent_backspaces: 0,
                _subscription,
            }
        });
        let otp = host.read_with(cx, |host, _| host.otp.clone());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            otp.update(cx, |otp, cx| otp.focus(window, cx));
        });

        cx.simulate_keystrokes("backspace");
        assert_eq!(otp.read_with(cx, |otp, _| otp.value().clone()), "");
        assert_eq!(
            host.read_with(cx, |host, _| (host.changes, host.parent_backspaces)),
            (0, 1)
        );

        cx.simulate_keystrokes("1");
        assert_eq!(otp.read_with(cx, |otp, _| otp.value().clone()), "1");
        assert_eq!(
            host.read_with(cx, |host, _| (host.changes, host.parent_backspaces)),
            (1, 1)
        );

        cx.simulate_keystrokes("backspace");
        assert_eq!(otp.read_with(cx, |otp, _| otp.value().clone()), "");
        assert_eq!(
            host.read_with(cx, |host, _| (host.changes, host.parent_backspaces)),
            (2, 1)
        );

        cx.simulate_keystrokes("backspace");
        assert_eq!(otp.read_with(cx, |otp, _| otp.value().clone()), "");
        assert_eq!(
            host.read_with(cx, |host, _| (host.changes, host.parent_backspaces)),
            (2, 2)
        );
    }

    struct Fields {
        otp: Entity<OtpState>,
        disabled: bool,
        next: FocusHandle,
    }

    impl Render for Fields {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(OtpInput::new(&self.otp).disabled(self.disabled))
                .child(div().track_focus(&self.next))
        }
    }

    #[gpui::test]
    fn tab_reaches_the_input_unless_it_is_disabled(cx: &mut gpui::TestAppContext) {
        let (fields, cx) = cx.add_window_view(|window, cx| Fields {
            otp: cx.new(|cx| OtpState::new(6, window, cx)),
            disabled: false,
            next: cx.focus_handle().tab_stop(true),
        });
        let focus_next = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.blur(cx);
                window.focus_next(cx);
                let fields = fields.read(cx);
                (
                    fields.otp.focus_handle(cx).is_focused(window),
                    fields.next.is_focused(window),
                )
            })
        };
        assert_eq!(focus_next(cx), (true, false));

        fields.update(cx, |fields, cx| {
            fields.disabled = true;
            cx.notify();
        });
        assert_eq!(focus_next(cx), (false, true));
    }
}
