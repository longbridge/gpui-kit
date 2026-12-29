use gpui::{
    AccessibleAction, App, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, Keystroke, KeystrokeEvent, Modifiers,
    ModifiersChangedEvent, ParentElement as _, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_base::{A11yDisabledExt as _, LogicalStyledExt as _};

use crate::{
    ActiveTheme as _, Disableable, Sizable, Size, StyleSized as _, StyledExt as _,
    ThemeStyled as _, kbd::Kbd, styled::DISABLED_OPACITY,
};

const CONTEXT: &str = "ShortcutInput";

/// Events emitted by a [`ShortcutInputState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutInputEvent {
    /// The user recorded another shortcut, or cleared it (`None`).
    Change(Option<Keystroke>),
}

/// State of a [`ShortcutInput`]: the shortcut it holds and its focus.
pub struct ShortcutInputState {
    focus_handle: FocusHandle,
    value: Option<Keystroke>,
    /// The last key taken, until it is released.
    held: Option<HeldKey>,
    _subscriptions: [Subscription; 2],
}

/// A key that is down, and may be sending repeats.
struct HeldKey {
    keystroke: Keystroke,
    /// The modifiers that are down. The keystroke may leave Shift out: Shift+1
    /// is `!` on some platforms.
    modifiers: Modifiers,
    /// Whether a modifier was released since the press.
    modifier_released: bool,
}

impl ShortcutInputState {
    /// Create a state that holds no shortcut.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Key bindings run before key listeners, so the keys are taken here,
        // ahead of both, or recording a shortcut would also run it.
        let state = cx.weak_entity();
        let interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            _ = state.update(cx, |state, cx| state.on_keystroke(event, window, cx));
        });
        let focus_handle = cx.focus_handle().tab_stop(true);
        let blur = cx.on_blur(&focus_handle, window, |state, _, _| state.held = None);

        Self {
            focus_handle,
            value: None,
            held: None,
            _subscriptions: [interceptor, blur],
        }
    }

    /// Set the initial shortcut.
    pub fn default_value(mut self, value: impl Into<Option<Keystroke>>) -> Self {
        self.value = value.into().map(without_character);
        self
    }

    /// Return the shortcut, or `None` when there is none.
    pub fn value(&self) -> Option<&Keystroke> {
        self.value.as_ref()
    }

    /// Set the shortcut, or clear it with `None`, without emitting
    /// [`ShortcutInputEvent::Change`].
    pub fn set_value(
        &mut self,
        value: impl Into<Option<Keystroke>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.value = value.into().map(without_character);
        cx.notify();
    }

    fn on_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A handle stays focused after its element is disabled or leaves the
        // window. The rendered key context tells that the input is still there;
        // without it the app would lose every shortcut.
        if !self.focus_handle.is_focused(window)
            || !event
                .context_stack
                .last()
                .is_some_and(|context| context.contains(CONTEXT))
        {
            return;
        }

        let recorded = Recorded::new(&event.keystroke);
        if recorded == Recorded::FocusMove {
            return;
        }
        cx.stop_propagation();
        if recorded == Recorded::Nothing || self.is_repeat(&event.keystroke) {
            return;
        }

        self.held = Some(HeldKey {
            modifiers: window.modifiers() | event.keystroke.modifiers,
            keystroke: event.keystroke.clone(),
            modifier_released: false,
        });
        match recorded {
            Recorded::Shortcut(shortcut) => self.record(Some(shortcut), cx),
            Recorded::Clear => self.record(None, cx),
            Recorded::Cancel => window.blur(cx),
            Recorded::FocusMove | Recorded::Nothing => {}
        }
    }

    /// Whether the keystroke repeats the held key. A [`KeystrokeEvent`] does not
    /// tell. After a modifier is released the repeats may name another key, as
    /// `!` turns into `1`, so every key is one until the held key is released.
    fn is_repeat(&self, keystroke: &Keystroke) -> bool {
        self.held.as_ref().is_some_and(|held| {
            held.modifier_released
                || (held.keystroke.key == keystroke.key
                    && keystroke.modifiers.is_subset_of(&held.modifiers))
        })
    }

    /// Pressing a modifier starts another shortcut. AppKit sends no key up
    /// while Command is held, so any change ends the hold of such a key: a late
    /// repeat is better than ignoring a key the user pressed again.
    fn on_modifiers_changed(&mut self, modifiers: Modifiers) {
        self.held = self
            .held
            .take()
            .filter(|held| !held.modifiers.platform && modifiers.is_subset_of(&held.modifiers))
            .map(|held| HeldKey {
                modifier_released: held.modifier_released || modifiers != held.modifiers,
                modifiers,
                ..held
            });
    }

    fn record(&mut self, value: Option<Keystroke>, cx: &mut Context<Self>) {
        if self.value == value {
            return;
        }
        self.value = value.clone();
        cx.emit(ShortcutInputEvent::Change(value));
        cx.notify();
    }
}

impl EventEmitter<ShortcutInputEvent> for ShortcutInputState {}

impl Focusable for ShortcutInputState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// The character a key types is no part of a shortcut.
fn without_character(keystroke: Keystroke) -> Keystroke {
    Keystroke {
        key_char: None,
        ..keystroke
    }
}

/// What a keystroke means to the recording.
#[derive(Debug, PartialEq, Eq)]
enum Recorded {
    /// The shortcut to hold.
    Shortcut(Keystroke),
    /// Backspace or Delete alone: no shortcut.
    Clear,
    /// Escape alone: stop recording.
    Cancel,
    /// Tab or Shift+Tab: move the focus, as from any control.
    FocusMove,
    /// A modifier alone: wait for a key.
    Nothing,
}

impl Recorded {
    fn new(keystroke: &Keystroke) -> Self {
        let modifiers = keystroke.modifiers;
        let other_than_shift =
            modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;

        match keystroke.key.as_str() {
            _ if keystroke.is_modifier_key() => Self::Nothing,
            "tab" if !other_than_shift => Self::FocusMove,
            "escape" if !modifiers.modified() => Self::Cancel,
            "backspace" | "delete" if !modifiers.modified() => Self::Clear,
            _ => Self::Shortcut(without_character(keystroke.clone())),
        }
    }
}

/// An input that records a keyboard shortcut: while it is focused, the next
/// key pressed with its modifiers becomes its value.
///
/// Every key belongs to the input while it has the focus, so the app's key
/// bindings do not run. Backspace or Delete alone clears the shortcut, Escape
/// alone or a press elsewhere leaves the input, and Tab moves the focus as usual.
#[derive(IntoElement)]
pub struct ShortcutInput {
    state: Entity<ShortcutInputState>,
    style: StyleRefinement,
    size: Size,
    disabled: bool,
    placeholder: Option<SharedString>,
    accessibility_label: Option<SharedString>,
}

impl ShortcutInput {
    /// Create an input bound to a [`ShortcutInputState`].
    pub fn new(state: &Entity<ShortcutInputState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            size: Size::default(),
            disabled: false,
            placeholder: None,
            accessibility_label: None,
        }
    }

    /// Set the text shown while there is no shortcut.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Set the name screen readers announce: the command the shortcut runs.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }
}

impl Disableable for ShortcutInput {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Sizable for ShortcutInput {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for ShortcutInput {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ShortcutInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.read(cx);
        let focus_handle = state.focus_handle.clone();
        let shortcut = state.value.clone();
        let is_focused = focus_handle.is_focused(window);
        let focused = is_focused && !self.disabled;

        if is_focused && self.disabled {
            // Do not resume recording by itself once it is enabled again.
            let focus_handle = focus_handle.clone();
            window.defer(cx, move |window, cx| {
                if focus_handle.is_focused(window) {
                    window.blur(cx);
                }
            });
        }

        div()
            .id(("shortcut-input", self.state.entity_id()))
            .role(Role::Button)
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when_some(shortcut.as_ref(), |this, shortcut| {
                this.aria_value(Kbd::format_for_os(shortcut, cx.platform_info().os))
            })
            .when_some(self.placeholder.clone(), |this, placeholder| {
                this.aria_placeholder(placeholder)
            })
            .when(!self.disabled, |this| {
                this.key_context(CONTEXT)
                    .track_focus(&focus_handle)
                    .on_key_up(window.listener_for(&self.state, |state, _, _, _| state.held = None))
                    .on_modifiers_changed(window.listener_for(
                        &self.state,
                        |state, event: &ModifiersChangedEvent, _, _| {
                            state.on_modifiers_changed(event.modifiers)
                        },
                    ))
                    .on_a11y_action(AccessibleAction::Click, {
                        let focus_handle = focus_handle.clone();
                        move |_, window, cx| focus_handle.focus(window, cx)
                    })
            })
            .flex_row_dir(cx)
            .items_center()
            .w_full()
            .input_h(self.size)
            .input_px(self.size)
            .input_text_size(self.size)
            .rounded(cx.theme().radius)
            .bg(cx.theme().input_background())
            .border_1()
            .border_color(if focused {
                cx.theme().ring
            } else {
                cx.theme().input
            })
            .text_color(if shortcut.is_some() {
                cx.theme().foreground
            } else {
                cx.theme().muted_foreground
            })
            .when(self.disabled, |this| this.opacity(DISABLED_OPACITY))
            .refine_style(&self.style)
            .when(focused, |this| {
                // A press on something that takes no focus must not leave the
                // input recording the app's next shortcut.
                this.on_mouse_down_out(move |_, window, cx| {
                    // The press may have moved the focus already, such as back
                    // to the editor when it closes a popover.
                    if focus_handle.is_focused(window) {
                        window.blur(cx);
                    }
                })
                .focus_ring_style(window, cx)
            })
            .child(div().min_w_0().truncate().map(|this| match shortcut {
                Some(shortcut) => this.child(Kbd::new(shortcut).appearance(false)),
                None => this.children(self.placeholder),
            }))
            .a11y_disabled(self.disabled)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use gpui::{
        AppContext as _, KeyBinding, KeyUpEvent, Render, TestAppContext, VisualTestContext,
        actions, point, px,
    };

    use super::*;
    use crate::{Root, WindowExt as _};

    actions!(shortcut_input_tests, [NewTab]);

    struct Settings {
        state: Entity<ShortcutInputState>,
        changes: Vec<Option<Keystroke>>,
        /// How often the app's binding ran.
        new_tabs: Rc<Cell<usize>>,
        shown: bool,
        disabled: bool,
        /// What a press elsewhere focuses, as a popover does when it closes.
        closes_to: Option<FocusHandle>,
        _subscription: Subscription,
    }

    impl Render for Settings {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .when(self.shown, |this| {
                    this.child(
                        div()
                            .when_some(self.closes_to.clone(), |this, handle| {
                                this.on_mouse_down_out(move |_, window, cx| {
                                    handle.focus(window, cx)
                                })
                            })
                            .child(ShortcutInput::new(&self.state).disabled(self.disabled)),
                    )
                })
                .child(
                    div()
                        .id("next")
                        .debug_selector(|| "next".into())
                        .focusable()
                        .tab_stop(true)
                        .size(px(20.)),
                )
        }
    }

    fn settings(cx: &mut TestAppContext) -> (Entity<Settings>, &mut VisualTestContext) {
        let new_tabs = Rc::new(Cell::new(0));
        cx.update(|cx| {
            crate::init(cx);
            cx.on_action({
                let new_tabs = new_tabs.clone();
                move |_: &NewTab, _| new_tabs.set(new_tabs.get() + 1)
            });
            cx.bind_keys([
                KeyBinding::new("ctrl-shift-t", NewTab, None),
                KeyBinding::new("shift", NewTab, None),
                KeyBinding::new("ctrl-k ctrl-s", NewTab, None),
            ]);
        });
        let slot = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view({
            let slot = slot.clone();
            move |window, cx| {
                let view = cx.new(|cx| {
                    let state = cx.new(|cx| ShortcutInputState::new(window, cx));
                    Settings {
                        _subscription: cx.subscribe(
                            &state,
                            |this: &mut Settings, _, event: &ShortcutInputEvent, _| {
                                let ShortcutInputEvent::Change(value) = event;
                                this.changes.push(value.clone());
                            },
                        ),
                        state,
                        changes: Vec::new(),
                        new_tabs,
                        shown: true,
                        disabled: false,
                        closes_to: None,
                    }
                });
                slot.replace(Some(view.clone()));
                Root::new(view, window, cx)
            }
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (slot.take().unwrap(), cx)
    }

    fn click(cx: &mut VisualTestContext) {
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
    }

    fn keystroke(source: &'static str) -> Option<Keystroke> {
        Some(Keystroke::parse(source).unwrap())
    }

    fn value(settings: &Entity<Settings>, cx: &VisualTestContext) -> Option<Keystroke> {
        cx.read(|cx| settings.read(cx).state.read(cx).value().cloned())
    }

    fn is_focused(settings: &Entity<Settings>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let state = settings.read(cx).state.clone();
            state.focus_handle(cx).is_focused(window)
        })
    }

    #[gpui::test]
    fn records_the_next_keystroke_instead_of_running_its_binding(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        cx.simulate_keystrokes("ctrl-shift-t");
        settings.read_with(cx, |this, _| assert_eq!(this.new_tabs.get(), 1));

        click(cx);
        // The repeated `f11` is what a held key sends.
        cx.simulate_keystrokes("ctrl-shift-t f11 f11 ctrl-k ctrl-s enter space");
        settings.read_with(cx, |this, _| {
            assert_eq!(this.new_tabs.get(), 1);
            assert_eq!(
                this.changes,
                ["ctrl-shift-t", "f11", "ctrl-k", "ctrl-s", "enter", "space"].map(keystroke)
            );
        });

        // The value is what the keymap matches and `KeyBinding` loads.
        cx.simulate_keystrokes("ctrl-shift-t");
        let recorded = value(&settings, cx).unwrap();
        cx.update(|_, cx| {
            let source = recorded.unparse(cx.platform_info().os);
            let binding =
                KeyBinding::load(&source, Box::new(NewTab), None, false, None, cx).unwrap();
            assert_eq!(binding.match_keystrokes(&[recorded]), Some(false));
        });

        cx.simulate_keystrokes("escape ctrl-shift-t");
        settings.read_with(cx, |this, _| assert_eq!(this.new_tabs.get(), 2));
    }

    #[gpui::test]
    fn a_held_key_repeats_nothing(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        let state = settings.read_with(cx, |this, _| this.state.clone());
        let changes = |cx: &mut VisualTestContext| {
            settings.update(cx, |this, _| std::mem::take(&mut this.changes))
        };
        let control_shift = Modifiers {
            shift: true,
            ..Modifiers::control()
        };
        click(cx);

        // Shift is released before the key, which goes on repeating.
        cx.simulate_modifiers_change(control_shift);
        cx.simulate_keystrokes("ctrl-shift-t ctrl-shift-t");
        cx.simulate_modifiers_change(Modifiers::control());
        cx.simulate_keystrokes("ctrl-t");
        cx.simulate_modifiers_change(Modifiers::default());
        cx.simulate_keystrokes("t t");
        assert_eq!(changes(cx), [keystroke("ctrl-shift-t")]);

        // The app refuses the shortcut while the key is held.
        state.update_in(cx, |state, window, cx| state.set_value(None, window, cx));
        cx.simulate_keystrokes("t");
        assert_eq!(changes(cx), []);

        // The key is pressed again.
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("t").unwrap(),
        });
        cx.simulate_keystrokes("t");
        assert_eq!(changes(cx), [keystroke("t")]);

        // Shift+1 is `!` on some platforms, and its repeats turn into `1` once
        // Shift is released.
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("t").unwrap(),
        });
        for first_released in [Modifiers::control(), Modifiers::shift()] {
            cx.simulate_modifiers_change(control_shift);
            cx.simulate_keystrokes("ctrl-! ctrl-!");
            cx.simulate_modifiers_change(first_released);
            cx.simulate_keystrokes(if first_released.shift { "!" } else { "ctrl-1" });
            cx.simulate_modifiers_change(Modifiers::default());
            cx.simulate_keystrokes("1 1");
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse("1").unwrap(),
            });
            assert_eq!(changes(cx), [keystroke("ctrl-!")]);
            state.update_in(cx, |state, window, cx| state.set_value(None, window, cx));
        }

        // AppKit sends no key up while Command is held, so a key pressed again
        // after a modifier changed is taken.
        cx.simulate_modifiers_change(Modifiers::command_shift());
        cx.simulate_keystrokes("cmd-shift-k");
        cx.simulate_modifiers_change(Modifiers::command());
        cx.simulate_keystrokes("cmd-k cmd-backspace");
        cx.simulate_modifiers_change(Modifiers::default());
        cx.simulate_keystrokes("backspace");
        assert_eq!(
            changes(cx),
            [
                keystroke("cmd-shift-k"),
                keystroke("cmd-k"),
                keystroke("cmd-backspace"),
                None
            ]
        );
    }

    #[gpui::test]
    fn a_press_elsewhere_gives_the_keys_back(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        click(cx);
        cx.simulate_keystrokes("ctrl-j");
        cx.simulate_click(point(px(10.), px(300.)), Modifiers::default());
        assert!(!is_focused(&settings, cx));

        cx.simulate_keystrokes("ctrl-shift-t");
        settings.read_with(cx, |this, _| assert_eq!(this.new_tabs.get(), 1));
        assert_eq!(value(&settings, cx), keystroke("ctrl-j"));
    }

    #[gpui::test]
    fn a_press_that_closes_its_popover_keeps_the_restored_focus(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        let state = settings.read_with(cx, |this, _| this.state.clone());
        let editor = cx.update(|_, cx| cx.focus_handle());
        settings.update(cx, |this, cx| {
            this.closes_to = Some(editor.clone());
            cx.notify();
        });
        cx.update(|window, cx| state.focus_handle(cx).focus(window, cx));
        cx.run_until_parked();

        cx.simulate_click(point(px(10.), px(300.)), Modifiers::default());
        cx.update(|window, _| assert!(editor.is_focused(window)));
    }

    #[gpui::test]
    fn a_modifier_alone_waits_for_a_key(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        let press_shift = |cx: &mut VisualTestContext| {
            cx.simulate_modifiers_change(Modifiers::shift());
            cx.simulate_modifiers_change(Modifiers::default());
        };
        press_shift(cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        settings.read_with(cx, |this, _| assert_eq!(this.new_tabs.get(), 1));

        click(cx);
        press_shift(cx);
        settings.read_with(cx, |this, _| {
            assert_eq!(this.new_tabs.get(), 1);
            assert!(this.changes.is_empty());
        });
        assert!(is_focused(&settings, cx));
    }

    #[gpui::test]
    fn backspace_clears_escape_leaves_and_tab_moves_on(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        let state = settings.read_with(cx, |this, _| this.state.clone());
        let set = |source, cx: &mut VisualTestContext| {
            state.update_in(cx, |state, window, cx| {
                state.set_value(keystroke(source), window, cx)
            });
        };

        // A value the app sets is not reported.
        set("cmd-k", cx);
        assert_eq!(value(&settings, cx), keystroke("cmd-k"));
        settings.read_with(cx, |this, _| assert!(this.changes.is_empty()));

        // The character a key types is no part of the value.
        state.update_in(cx, |state, window, cx| {
            state.set_value(Keystroke::parse("a->ä").unwrap(), window, cx)
        });
        assert_eq!(value(&settings, cx), keystroke("a"));
        set("cmd-k", cx);

        click(cx);
        cx.simulate_keystrokes("backspace backspace");
        set("cmd-k", cx);
        cx.simulate_keystrokes("delete ctrl-backspace shift-escape ctrl-tab");
        settings.read_with(cx, |this, _| {
            assert_eq!(
                this.changes,
                [
                    None,
                    None,
                    keystroke("ctrl-backspace"),
                    keystroke("shift-escape"),
                    keystroke("ctrl-tab"),
                ]
            );
        });

        cx.simulate_keystrokes("escape");
        assert!(!is_focused(&settings, cx));
        assert_eq!(value(&settings, cx), keystroke("ctrl-tab"));

        click(cx);
        cx.simulate_keystrokes("tab");
        assert!(!is_focused(&settings, cx));
        cx.simulate_keystrokes("shift-tab");
        assert!(is_focused(&settings, cx));
        assert_eq!(value(&settings, cx), keystroke("ctrl-tab"));

        state.update_in(cx, |state, window, cx| state.set_value(None, window, cx));
        assert_eq!(value(&settings, cx), None);
        settings.read_with(cx, |this, _| assert_eq!(this.changes.len(), 5));
    }

    #[gpui::test]
    fn disabling_while_focused_gives_the_keys_back(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        let set_disabled = |disabled, cx: &mut VisualTestContext| {
            settings.update(cx, |this, cx| {
                this.disabled = disabled;
                cx.notify();
            });
            cx.run_until_parked();
        };

        click(cx);
        assert!(is_focused(&settings, cx));
        set_disabled(true, cx);
        assert!(!is_focused(&settings, cx));
        click(cx);
        assert!(!is_focused(&settings, cx));
        cx.simulate_keystrokes("ctrl-shift-t");

        set_disabled(false, cx);
        assert!(!is_focused(&settings, cx));
        cx.simulate_keystrokes("ctrl-shift-t");
        settings.read_with(cx, |this, _| {
            assert_eq!(this.new_tabs.get(), 2);
            assert!(this.changes.is_empty());
        });
    }

    #[gpui::test]
    fn removing_the_focused_input_gives_the_keys_back(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        click(cx);
        settings.update(cx, |this, cx| {
            this.shown = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-shift-t");
        settings.read_with(cx, |this, _| {
            assert_eq!(this.new_tabs.get(), 1);
            assert!(this.changes.is_empty());
        });
    }

    #[gpui::test]
    fn escape_ends_the_recording_before_it_closes_the_dialog(cx: &mut TestAppContext) {
        let (settings, cx) = settings(cx);
        let state = settings.read_with(cx, |this, _| this.state.clone());
        settings.update(cx, |this, cx| {
            this.shown = false;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.open_dialog(cx, {
                let state = state.clone();
                move |dialog, _, _| dialog.child(ShortcutInput::new(&state))
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| state.focus_handle(cx).focus(window, cx));
        cx.run_until_parked();

        cx.simulate_keystrokes("ctrl-j escape");
        assert_eq!(value(&settings, cx), keystroke("ctrl-j"));
        assert!(!is_focused(&settings, cx));
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));

        cx.simulate_keystrokes("escape");
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }
}
