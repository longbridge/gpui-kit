use std::time::Duration;

use gpui::{
    AnyElement, App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, Half,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    RenderOnce, Role, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled,
    Window, div, prelude::FluentBuilder as _, px,
};
use gpui_base::A11yDisabledExt as _;
use rust_i18n::t;

use crate::{
    ActiveTheme, Disableable, FocusableExt, Icon, IconName, Sizable, Size, StyleSized as _,
    StyledExt as _, ThemeStyled as _, kbd::Kbd,
};

/// Maximum number of strokes recorded in one shortcut sequence.
const MAX_STROKES: usize = 2;
/// Pause after the last stroke that commits the recording.
const STROKE_PAUSE: Duration = Duration::from_millis(1_000);

/// Events emitted by a [`KeybindingRecorderState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeybindingRecorderEvent {
    /// The recorded shortcut changed. `None` means it was cleared.
    Change(Option<Vec<gpui::Keystroke>>),
}

/// The state of a [`KeybindingRecorder`].
///
/// The state owns the recorded shortcut, the recording flag and focus. The
/// application listens for [`KeybindingRecorderEvent::Change`] and renders the
/// view with [`KeybindingRecorder::new`].
///
/// A recorder holds a sequence of up to two [`Keystroke`]s, such as
/// `cmd-k cmd-s`. Each recorded stroke carries the modifiers and key with
/// `key_char` cleared, so it names the key combination rather than the
/// character the key would type. While recording, every non-modifier key —
/// including Tab — appends a stroke. Enter, losing focus, or a short pause
/// after the last stroke commits the sequence; Escape or clicking the field
/// again cancels and keeps the previous value.
pub struct KeybindingRecorderState {
    focus_handle: FocusHandle,
    binding: Vec<gpui::Keystroke>,
    draft: Vec<gpui::Keystroke>,
    recording: bool,
    pause_token: u64,
    _blur_subscription: gpui::Subscription,
}

impl KeybindingRecorderState {
    /// Create a recorder state with no shortcut bound.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let blur_subscription = cx.on_blur(&focus_handle, window, Self::on_blur);
        Self {
            focus_handle,
            binding: Vec::new(),
            draft: Vec::new(),
            recording: false,
            pause_token: 0,
            _blur_subscription: blur_subscription,
        }
    }

    /// Set the initial shortcut without emitting a change event.
    pub fn default_value(mut self, binding: impl Into<Vec<gpui::Keystroke>>) -> Self {
        self.binding = binding.into();
        self
    }

    /// Return the bound shortcut sequence, empty when no shortcut is bound.
    pub fn value(&self) -> &[gpui::Keystroke] {
        &self.binding
    }

    /// Whether the recorder is waiting for the next shortcut.
    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Replace the shortcut without emitting a change event.
    pub fn set_value(&mut self, value: impl Into<Vec<gpui::Keystroke>>, cx: &mut Context<Self>) {
        self.binding = value.into();
        self.stop_recording();
        cx.notify();
    }

    /// Clear the shortcut and emit [`KeybindingRecorderEvent::Change`].
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.stop_recording();
        if !self.binding.is_empty() {
            self.binding.clear();
            cx.emit(KeybindingRecorderEvent::Change(None));
        }
        cx.notify();
    }

    /// Start recording the next shortcut and focus the recorder.
    pub(crate) fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording {
            return;
        }
        self.recording = true;
        self.draft.clear();
        self.bump_pause_token();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Stop recording without changing the bound shortcut.
    pub(crate) fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording {
            self.stop_recording();
            cx.notify();
        }
    }

    fn stop_recording(&mut self) {
        self.recording = false;
        self.draft.clear();
        self.bump_pause_token();
    }

    fn bump_pause_token(&mut self) {
        self.pause_token = self.pause_token.wrapping_add(1);
    }

    fn finish_recording(&mut self, cx: &mut Context<Self>) {
        if !self.recording {
            return;
        }
        self.recording = false;
        self.bump_pause_token();
        let draft = std::mem::take(&mut self.draft);
        if !draft.is_empty() && self.binding != draft {
            self.binding = draft;
            cx.emit(KeybindingRecorderEvent::Change(Some(self.binding.clone())));
        }
        cx.notify();
    }

    fn draft(&self) -> &[gpui::Keystroke] {
        &self.draft
    }

    fn on_blur(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.finish_recording(cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if !self.recording {
            // Enter and Space start recording when the recorder itself is focused.
            if !keystroke.modifiers.modified()
                && matches!(keystroke.key.as_str(), "enter" | "space")
            {
                window.prevent_default();
                cx.stop_propagation();
                self.start_recording(window, cx);
            }
            return;
        }

        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            window.prevent_default();
            cx.stop_propagation();
            self.cancel_recording(cx);
            return;
        }

        if keystroke.key == "enter" && !keystroke.modifiers.modified() {
            window.prevent_default();
            cx.stop_propagation();
            self.finish_recording(cx);
            return;
        }

        if is_modifier_key(keystroke) {
            // Modifier-only presses describe the shortcut being built, not a
            // shortcut of their own. Keep recording and consume the press so
            // ancestors do not react to it. A modifier held while starting the
            // next chord must not let the pause timer commit the strokes
            // already recorded.
            window.prevent_default();
            cx.stop_propagation();
            if !self.draft.is_empty() {
                self.bump_pause_token();
            }
            return;
        }

        window.prevent_default();
        cx.stop_propagation();
        let recorded = gpui::Keystroke {
            modifiers: keystroke.modifiers,
            key: keystroke.key.clone(),
            key_char: None,
        };
        self.draft.push(recorded);
        if self.draft.len() >= MAX_STROKES {
            self.finish_recording(cx);
            return;
        }

        self.bump_pause_token();
        let token = self.pause_token;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STROKE_PAUSE).await;
            _ = this.update(cx, |state, cx| {
                if state.recording && state.pause_token == token {
                    state.finish_recording(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }
}

fn is_modifier_key(keystroke: &gpui::Keystroke) -> bool {
    matches!(
        keystroke.key.as_str(),
        "control"
            | "ctrl"
            | "shift"
            | "alt"
            | "option"
            | "platform"
            | "meta"
            | "super"
            | "cmd"
            | "command"
            | "win"
            | "windows"
            | "fn"
    )
}

impl EventEmitter<KeybindingRecorderEvent> for KeybindingRecorderState {}

impl Focusable for KeybindingRecorderState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for KeybindingRecorderState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The state is not a view; render `KeybindingRecorder` with it instead.
        div()
    }
}

/// A shortcut recorder element.
///
/// Clicking the control or pressing Enter/Space while it is focused starts
/// recording. Each non-modifier keystroke appends to a sequence of up to two
/// strokes; reaching two strokes, Enter, losing focus, or a short pause after
/// the last stroke commits it. Escape or clicking again cancels and keeps the
/// previous value, and the clear button (or [`KeybindingRecorderState::clear`])
/// clears it.
#[derive(IntoElement)]
pub struct KeybindingRecorder {
    id: ElementId,
    style: StyleRefinement,
    state: Entity<KeybindingRecorderState>,
    size: Size,
    disabled: bool,
    cleanable: bool,
    placeholder: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    focus_ring_enabled: bool,
}

impl KeybindingRecorder {
    /// Create a recorder element bound to a [`KeybindingRecorderState`].
    pub fn new(state: &Entity<KeybindingRecorderState>) -> Self {
        Self {
            id: ("keybinding-recorder", state.entity_id()).into(),
            style: StyleRefinement::default(),
            state: state.clone(),
            size: Size::Medium,
            disabled: false,
            cleanable: true,
            placeholder: None,
            accessibility_label: None,
            accessibility_id: None,
            focus_ring_enabled: true,
        }
    }

    /// Set the text shown when no shortcut is bound.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Set the name a screen reader announces for the control.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients.
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set whether a clear button is shown for a bound shortcut, default is true.
    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.cleanable = cleanable;
        self
    }
}

impl Disableable for KeybindingRecorder {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Sizable for KeybindingRecorder {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl FocusableExt for KeybindingRecorder {
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring_enabled = enabled;
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.focus_ring_enabled
    }
}

impl Styled for KeybindingRecorder {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for KeybindingRecorder {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.read(cx);
        let recording = state.is_recording();
        let binding = state.value().to_vec();
        let draft = state.draft().to_vec();
        let focus_handle = state.focus_handle(cx);
        let focused = focus_handle.is_focused(window) && !self.disabled;
        let disabled = self.disabled;
        let size = self.size;
        let cleanable = self.cleanable;

        let text_color = if disabled {
            cx.theme().muted_foreground.opacity(0.5)
        } else {
            cx.theme().foreground
        };
        let border_color = if focused {
            cx.theme().ring
        } else if disabled {
            cx.theme().input.opacity(0.5)
        } else {
            cx.theme().input
        };

        let status = if recording {
            if draft.is_empty() {
                div()
                    .text_color(cx.theme().primary)
                    .child(t!("KeybindingRecorder.PressKeys").to_string())
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(render_strokes(&draft))
                    .child(div().text_color(cx.theme().primary).child("…"))
                    .into_any_element()
            }
        } else if !binding.is_empty() {
            render_strokes(&binding)
        } else {
            let placeholder = self
                .placeholder
                .clone()
                .unwrap_or_else(|| t!("KeybindingRecorder.Unset").to_string().into());
            div()
                .text_color(cx.theme().muted_foreground)
                .child(placeholder)
                .into_any_element()
        };

        let accessibility_label = self.accessibility_label.or_else(|| {
            let strokes = if recording && !draft.is_empty() {
                &draft
            } else {
                &binding
            };
            if strokes.is_empty() {
                return None;
            }
            let os = cx.platform_info().os;
            Some(
                strokes
                    .iter()
                    .map(|stroke| stroke.unparse(os))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .into(),
            )
        });
        let clear_state = self.state.clone();
        let muted = cx.theme().tokens.muted;
        let clear_button =
            (cleanable && !disabled && !recording && !binding.is_empty()).then(|| {
                div()
                    .id("keybinding-recorder-clear")
                    .debug_selector(|| "keybinding-recorder-clear".into())
                    .role(Role::Button)
                    .aria_label(t!("KeybindingRecorder.Clear").to_string())
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(cx.theme().radius.half())
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |this| this.bg(muted))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        clear_state.update(cx, |state, cx| state.clear(cx));
                    })
                    .child(Icon::new(IconName::Close).with_size(Size::Small))
            });

        let state = self.state.clone();
        div()
            .id(self.id)
            .role(Role::Button)
            .when_some(accessibility_label, |this, label| this.aria_label(label))
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .input_h(size)
            .input_px(size)
            .rounded(cx.theme().radius)
            .bg(cx.theme().input_background())
            .border_1()
            .border_color(border_color)
            .text_color(text_color)
            .line_height(gpui::relative(1.))
            .map(|this| match size {
                Size::Size(_) => this,
                size => this.input_text_size(size),
            })
            .when(!disabled, |this| {
                this.track_focus(&focus_handle.clone().tab_stop(true))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        let state = state.clone();
                        state.update(cx, |state, cx| {
                            if state.is_recording() {
                                state.cancel_recording(cx);
                            } else {
                                state.start_recording(window, cx);
                            }
                        });
                    })
                    .on_key_down(
                        window.listener_for(&self.state, KeybindingRecorderState::on_key_down),
                    )
            })
            .when(disabled, |this| {
                this.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .when(focused && self.focus_ring_enabled, |this| {
                this.focus_ring_style(window, cx)
            })
            .child(div().min_w_0().overflow_hidden().child(status))
            .when_some(clear_button, |this, button| this.child(button))
            .when(disabled, |this| this.opacity(0.5))
            .refine_style(&self.style)
            .a11y_disabled(disabled)
    }
}

fn render_strokes(strokes: &[gpui::Keystroke]) -> AnyElement {
    let mut row = div().flex().items_center();
    for (index, stroke) in strokes.iter().enumerate() {
        if index > 0 {
            row = row.child(div().child(" "));
        }
        row = row.child(Kbd::new(stroke.clone()));
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Render,
        TestAppContext, VisualTestContext, point,
    };

    use super::*;

    struct Harness {
        state: Entity<KeybindingRecorderState>,
        _subscription: gpui::Subscription,
        disabled: bool,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            KeybindingRecorder::new(&self.state)
                .accessibility_label("Run")
                .disabled(self.disabled)
                .placeholder("Unset")
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        disabled: bool,
    ) -> (
        &mut VisualTestContext,
        Entity<KeybindingRecorderState>,
        Rc<RefCell<Vec<Option<Vec<Keystroke>>>>>,
    ) {
        cx.update(crate::init);
        let changes: Rc<RefCell<Vec<Option<Vec<Keystroke>>>>> = Rc::default();
        let state_slot: Rc<RefCell<Option<Entity<KeybindingRecorderState>>>> = Rc::default();
        let changes_for_window = changes.clone();
        let state_slot_for_window = state_slot.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let state = cx.new(|cx| KeybindingRecorderState::new(window, cx));
            let changes = changes_for_window.clone();
            let subscription = cx.subscribe(&state, move |_: &mut Harness, _, event, _| {
                let KeybindingRecorderEvent::Change(binding) = event;
                changes.borrow_mut().push(binding.clone());
            });
            state_slot_for_window.borrow_mut().replace(state.clone());
            Harness {
                state,
                _subscription: subscription,
                disabled,
            }
        });
        cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        let state = state_slot.borrow().clone().expect("state");
        (cx, state, changes)
    }

    fn press_key(cx: &mut VisualTestContext, key: &str) {
        let keystroke =
            cx.update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    fn wait_pause(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(STROKE_PAUSE);
        cx.run_until_parked();
    }

    fn keys(keys: &[&'static str]) -> Vec<Keystroke> {
        keys.iter()
            .map(|key| Keystroke::parse(key).unwrap())
            .collect()
    }

    #[gpui::test]
    fn clicking_and_pressing_a_shortcut_records_after_the_pause(cx: &mut TestAppContext) {
        let (cx, state, changes) = harness(cx, false);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        assert!(cx.read(|cx| state.read(cx).is_recording()));

        press_key(cx, "ctrl-k");
        assert!(cx.read(|cx| state.read(cx).is_recording()));
        assert!(cx.read(|cx| state.read(cx).value().is_empty()));
        assert!(changes.borrow().is_empty());

        wait_pause(cx);
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        assert_eq!(
            cx.read(|cx| state.read(cx).value().to_vec()),
            keys(&["ctrl-k"])
        );
        assert_eq!(*changes.borrow(), vec![Some(keys(&["ctrl-k"]))]);
    }

    #[gpui::test]
    fn two_stroke_chord_records_and_commits_at_the_cap(cx: &mut TestAppContext) {
        let (cx, state, changes) = harness(cx, false);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        press_key(cx, "ctrl-k");
        assert!(cx.read(|cx| state.read(cx).is_recording()));
        assert_eq!(
            cx.read(|cx| state.read(cx).draft().to_vec()),
            keys(&["ctrl-k"])
        );

        press_key(cx, "ctrl-s");
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        let expected = keys(&["ctrl-k", "ctrl-s"]);
        assert_eq!(cx.read(|cx| state.read(cx).value().to_vec()), expected);
        assert_eq!(*changes.borrow(), vec![Some(expected)]);
    }

    #[gpui::test]
    fn enter_and_blur_finish_while_escape_and_click_again_cancel(cx: &mut TestAppContext) {
        let (cx, state, changes) = harness(cx, false);
        cx.update(|_, cx| {
            state.update(cx, |state, cx| {
                state.set_value([Keystroke::parse("ctrl-j").unwrap()], cx);
            });
        });

        // Enter commits the pending sequence.
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        press_key(cx, "ctrl-k");
        press_key(cx, "enter");
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        assert_eq!(
            cx.read(|cx| state.read(cx).value().to_vec()),
            keys(&["ctrl-k"])
        );
        assert_eq!(*changes.borrow(), vec![Some(keys(&["ctrl-k"]))]);

        // Escape discards the draft and keeps the previous sequence.
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        press_key(cx, "ctrl-s");
        press_key(cx, "escape");
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        assert_eq!(
            cx.read(|cx| state.read(cx).value().to_vec()),
            keys(&["ctrl-k"])
        );
        assert_eq!(*changes.borrow(), vec![Some(keys(&["ctrl-k"]))]);

        // Clicking the field again also cancels without firing Change.
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        press_key(cx, "ctrl-l");
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        assert_eq!(
            cx.read(|cx| state.read(cx).value().to_vec()),
            keys(&["ctrl-k"])
        );
        assert_eq!(*changes.borrow(), vec![Some(keys(&["ctrl-k"]))]);

        // Losing focus commits the draft.
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        press_key(cx, "ctrl-s");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.update(|window, cx| state.read(cx).focus_handle.is_focused(window)));
        cx.update(|window, cx| {
            window.blur(cx);
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        assert_eq!(
            cx.read(|cx| state.read(cx).value().to_vec()),
            keys(&["ctrl-s"])
        );
        assert_eq!(
            *changes.borrow(),
            vec![Some(keys(&["ctrl-k"])), Some(keys(&["ctrl-s"]))]
        );
    }

    #[gpui::test]
    fn modifier_keys_stay_recording_and_cancel_the_pending_pause(cx: &mut TestAppContext) {
        let (cx, state, changes) = harness(cx, false);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        press_key(cx, "ctrl");
        assert!(cx.read(|cx| state.read(cx).is_recording()));

        press_key(cx, "ctrl-k");
        assert!(cx.read(|cx| state.read(cx).is_recording()));

        // Starting the next chord with a modifier keeps the draft open even
        // past the pause after the first stroke.
        press_key(cx, "ctrl");
        wait_pause(cx);
        assert!(cx.read(|cx| state.read(cx).is_recording()));
        assert!(changes.borrow().is_empty());

        press_key(cx, "ctrl-s");
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        let expected = keys(&["ctrl-k", "ctrl-s"]);
        assert_eq!(cx.read(|cx| state.read(cx).value().to_vec()), expected);
        assert_eq!(*changes.borrow(), vec![Some(expected)]);
    }

    #[gpui::test]
    fn clear_button_clears_and_disabled_recorder_is_inert(cx: &mut TestAppContext) {
        let (cx, state, changes) = harness(cx, false);
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_value([Keystroke::parse("ctrl-k").unwrap()], cx);
            });
            window.draw(cx).clear(cx);
        });
        let bounds = cx
            .debug_bounds("keybinding-recorder-clear")
            .expect("clear button is shown for a bound shortcut");
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(*changes.borrow(), vec![None]);
        assert!(cx.read(|cx| state.read(cx).value().is_empty()));
        assert!(cx.read(|cx| !state.read(cx).is_recording()));

        let (cx, state, changes) = harness(cx, true);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        assert!(!cx.read(|cx| state.read(cx).is_recording()));
        assert!(changes.borrow().is_empty());
    }
}
