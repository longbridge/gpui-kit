use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, Context, DismissEvent, ElementId, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _,
    Render, RenderOnce, Role, StatefulInteractiveElement as _, StyleRefinement, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _,
};

use crate::{
    DeferredPopover, GlobalState, Popup, ResolvedPosition, Selectable, StyledExt as _,
    actions::{Cancel, Confirm},
};

const CONTEXT: &str = "Popover";
/// The popover, unless the focus is in a text input it holds: that types and
/// submits with Enter and Space itself. A read-only one does neither.
const ACTIVATE_CONTEXT: &str = "Popover && !(Popover > (Input && !readonly))";
const CONTENT_CONTEXT: &str = "PopoverContent";

/// [`ACTIVATE_CONTEXT`] for an action that another binding dispatched.
fn is_typing_in_trigger(window: &Window) -> bool {
    window
        .context_stack()
        .iter()
        .skip_while(|context| !context.contains(CONTEXT))
        .any(|context| context.contains("Input") && !context.contains("readonly"))
}

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, Some(CONTEXT)),
        KeyBinding::new(
            "enter",
            Confirm { secondary: false },
            Some(ACTIVATE_CONTEXT),
        ),
        KeyBinding::new(
            "space",
            Confirm { secondary: false },
            Some(ACTIVATE_CONTEXT),
        ),
        KeyBinding::new("escape", Cancel, Some(CONTENT_CONTEXT)),
        // The content is still a descendant of the trigger's dispatch node.
        // Leave activation to its controls, not the trigger or an outer dialog.
        // More deeply scoped input bindings retain precedence.
        KeyBinding::new("enter", gpui::NoAction, Some(CONTENT_CONTEXT)),
        KeyBinding::new("space", gpui::NoAction, Some(CONTENT_CONTEXT)),
    ]);
}

type OpenChangeHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// State and focus lifecycle for an unstyled popover.
///
/// Applications own trigger/content construction, positioning, appearance, and
/// animation. This state owns the controlled open lifecycle, dismissal, focus
/// capture and restoration, and deferred-popup registration.
pub struct PopoverState {
    focus_handle: FocusHandle,
    tracked_focus_handle: Option<FocusHandle>,
    previous_focus_handle: Option<FocusHandle>,
    open: bool,
    on_open_change: Option<OpenChangeHandler>,
    dismiss_subscription: Option<Subscription>,
    /// Held while open, so that a state collected without being closed — this
    /// lives in element state — takes its registration with it.
    deferred_context: Option<DeferredPopover>,
}

impl PopoverState {
    pub fn new(default_open: bool, cx: &mut App) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            tracked_focus_handle: None,
            previous_focus_handle: None,
            open: default_open,
            on_open_change: None,
            dismiss_subscription: None,
            // A popover that starts open is still an open popup: it owns a
            // deferred interaction context from the start, so a popup opened
            // from inside it is nested and a press in that popup does not
            // dismiss it. Without this, only a popover opened by a transition
            // (its trigger, `show`, a controlled `open`) would register one.
            deferred_context: default_open.then(|| GlobalState::register_deferred_popover(cx)),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.toggle_open(window, cx);
        }
    }

    /// Whether a popup opened from inside this popover, such as a select's
    /// menu, is open.
    fn has_nested_popup(&self, cx: &App) -> bool {
        self.deferred_context
            .as_ref()
            .is_some_and(|context| GlobalState::has_deferred_popover_after(context, cx))
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.toggle_open(window, cx);
        }
    }

    #[doc(hidden)]
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        self.deferred_context = open.then(|| GlobalState::register_deferred_popover(cx));
    }

    #[doc(hidden)]
    pub fn sync_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.transition_to(open, false, window, cx);
    }

    /// Moves focus into the popover when it opens, or back to where it was
    /// when it closes. On close, `restore` is set only if focus was inside the
    /// popover, and holds the handle to give focus back to, if any. Skipped if
    /// a later transition has already flipped `open`.
    fn move_focus(
        &self,
        opening: bool,
        restore: Option<Option<FocusHandle>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.open != opening {
            return;
        }
        if opening {
            self.tracked_focus_handle
                .clone()
                .unwrap_or_else(|| self.focus_handle.clone())
                .focus(window, cx);
            return;
        }
        match restore {
            Some(Some(previous)) if previous.is_rendered(window) => previous.focus(window, cx),
            // There is nothing to give focus back to: nothing had it when the popover
            // opened, or that element has left the tree since. Left alone, focus would
            // stay on a handle that is no longer in the tree. A controlled popover gets
            // here after the frame that dropped its content, so a focus-lost listener
            // may already have moved focus to a rendered element; keep that.
            Some(_) => {
                if self.focus_handle.contains_focused(window, cx)
                    || window
                        .focused(cx)
                        .is_some_and(|focused| !focused.is_rendered(window))
                {
                    window.blur(cx);
                }
            }
            None => {}
        }
    }

    #[doc(hidden)]
    pub fn toggle_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.transition_to(!self.open, true, window, cx);
    }

    fn transition_to(
        &mut self,
        opening: bool,
        announce: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open == opening {
            return;
        }
        if opening {
            self.previous_focus_handle = window.focused(cx);
        }
        self.set_open(opening, cx);

        // Read now, while the last frame still has the popover's content.
        let restore = if self.open {
            None
        } else {
            let previous = self.previous_focus_handle.take();
            self.focus_handle
                .contains_focused(window, cx)
                .then_some(previous)
        };
        if announce {
            self.move_focus(self.open, restore, window, cx);
        } else {
            // A controlled popover syncs `open` while it renders, and that can
            // be in the middle of another element's prepaint: `MotionReveal`
            // lays out its child there. Elements before it have already
            // reported focus to the accessibility tree for this frame, so
            // focus moves after the frame instead of reporting a second one.
            let state = cx.entity().downgrade();
            let opening = self.open;
            window.defer(cx, move |window, cx| {
                _ = state.update(cx, |state, cx| {
                    state.move_focus(opening, restore, window, cx)
                });
            });
        }

        if self.open {
            // Weak: the subscription is stored on this state, so a strong
            // handle would keep the state, and its deferred-popover
            // registration, alive after its trigger is gone.
            let state = cx.entity().downgrade();
            self.dismiss_subscription =
                Some(
                    window.subscribe(&cx.entity(), cx, move |_, _: &DismissEvent, window, cx| {
                        _ = state.update(cx, |state, cx| state.dismiss(window, cx));
                        window.refresh();
                    }),
                );
        } else {
            self.dismiss_subscription = None;
        }

        if announce && let Some(callback) = self.on_open_change.as_ref() {
            callback(&opening, window, cx);
        }
        cx.notify();
    }

    #[doc(hidden)]
    pub fn track_focus(&mut self, focus_handle: Option<FocusHandle>) {
        self.tracked_focus_handle = focus_handle;
    }

    #[doc(hidden)]
    pub fn set_on_open_change(&mut self, handler: Option<OpenChangeHandler>) {
        self.on_open_change = handler;
    }

    #[doc(hidden)]
    pub fn on_action_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
    }
}

impl Focusable for PopoverState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PopoverState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl EventEmitter<DismissEvent> for PopoverState {}

type TriggerBuilder = Box<dyn FnOnce(bool, &Window, &App) -> AnyElement>;
type ContentBuilder =
    Box<dyn FnOnce(&mut PopoverState, &mut Window, &mut Context<PopoverState>) -> AnyElement>;

/// An unstyled popover owning trigger interaction, open state, dismissal, and focus.
///
/// Enter and Space on the trigger toggle the popover, unless the trigger is a
/// text input that can be edited, which keeps both keys. Inside the content, those
/// keys belong to the focused control instead; Escape dismisses the popover and
/// restores the previous focus.
#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    style: StyleRefinement,
    anchor: Anchor,
    offset: gpui::Pixels,
    boundary: Option<gpui::Bounds<gpui::Pixels>>,
    on_position: Option<Box<dyn Fn(ResolvedPosition, gpui::Bounds<gpui::Pixels>)>>,
    default_open: bool,
    open: Option<bool>,
    tracked_focus_handle: Option<FocusHandle>,
    trigger: Option<TriggerBuilder>,
    content: Option<ContentBuilder>,
    mouse_button: MouseButton,
    overlay_closable: bool,
    on_open_change: Option<OpenChangeHandler>,
}

impl Popover {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            anchor: Anchor::TopLeft,
            offset: gpui::px(0.),
            boundary: None,
            on_position: None,
            default_open: false,
            open: None,
            tracked_focus_handle: None,
            trigger: None,
            content: None,
            mouse_button: MouseButton::Left,
            overlay_closable: true,
            on_open_change: None,
        }
    }

    pub fn anchor(mut self, anchor: impl Into<Anchor>) -> Self {
        self.anchor = anchor.into();
        self
    }

    /// Gap from the trigger along the anchor's outward direction, zero by default.
    pub fn offset(mut self, offset: gpui::Pixels) -> Self {
        self.offset = offset;
        self
    }

    /// Keep the popup inside `boundary`, in window coordinates, rather than
    /// the whole window. See [`crate::Positioner::boundary`].
    pub fn boundary(mut self, boundary: gpui::Bounds<gpui::Pixels>) -> Self {
        self.boundary = Some(boundary);
        self
    }

    /// Observe geometry to supply presentation such as a pointer arrow.
    pub fn on_position(
        mut self,
        callback: impl Fn(ResolvedPosition, gpui::Bounds<gpui::Pixels>) + 'static,
    ) -> Self {
        self.on_position = Some(Box::new(callback));
        self
    }

    pub fn mouse_button(mut self, mouse_button: MouseButton) -> Self {
        self.mouse_button = mouse_button;
        self
    }

    pub fn trigger<T>(mut self, trigger: T) -> Self
    where
        T: Selectable + IntoElement + 'static,
    {
        self.trigger = Some(Box::new(|is_open, _, _| {
            let open = trigger.is_open();
            trigger.open(open || is_open).into_any_element()
        }));
        self
    }

    /// Supplies a trigger builder for higher-level presentation facades.
    #[doc(hidden)]
    pub fn trigger_with(
        mut self,
        trigger: impl FnOnce(bool, &Window, &App) -> AnyElement + 'static,
    ) -> Self {
        self.trigger = Some(Box::new(trigger));
        self
    }

    pub fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.tracked_focus_handle = Some(handle.clone());
        self
    }

    pub fn overlay_closable(mut self, closable: bool) -> Self {
        self.overlay_closable = closable;
        self
    }

    pub fn on_open_change(
        mut self,
        callback: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(callback));
        self
    }

    pub fn content<F, E>(mut self, content: F) -> Self
    where
        E: IntoElement,
        F: FnOnce(&mut PopoverState, &mut Window, &mut Context<PopoverState>) -> E + 'static,
    {
        self.content = Some(Box::new(move |state, window, cx| {
            content(state, window, cx).into_any_element()
        }));
        self
    }
}

/// Styles the trigger container: the element that takes part in the parent
/// layout and whose bounds the popup is anchored to.
impl Styled for Popover {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| {
            PopoverState::new(self.default_open, cx)
        });
        state.update(cx, |state, cx| {
            state.track_focus(self.tracked_focus_handle);
            state.set_on_open_change(self.on_open_change);
            if let Some(open) = self.open {
                state.sync_open(open, window, cx);
            }
        });

        let open = state.read(cx).is_open();
        let focus_handle = state.read(cx).focus_handle(cx);
        let Some(trigger) = self.trigger else {
            return div().id("empty").into_any_element();
        };
        let parent_view_id = window.current_view();
        let popup = Popup::new(self.id, trigger(open, window, cx))
            .refine_style(&self.style)
            .anchor(self.anchor)
            .offset(self.offset)
            .when_some(self.boundary, |this, boundary| this.boundary(boundary))
            .when_some(self.on_position, |this, callback| {
                this.on_position(callback)
            })
            .key_context(CONTEXT)
            .on_action({
                let state = state.clone();
                move |_: &Confirm, window, cx| {
                    // Enter in an input inside a dialog is the dialog's confirm,
                    // which passes through here on its way up.
                    if is_typing_in_trigger(window) {
                        cx.propagate();
                        return;
                    }
                    state.update(cx, |state, cx| state.toggle_open(window, cx));
                    cx.notify(parent_view_id);
                }
            })
            .on_mouse_down(self.mouse_button, {
                let state = state.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    state.update(cx, |state, cx| {
                        if state.is_open() == open {
                            state.toggle_open(window, cx);
                        }
                    });
                    cx.notify(parent_view_id);
                }
            });
        if !open {
            return popup.into_any_element();
        }

        let content = div()
            .id("content")
            // A popover surface is a non-modal dialog: it takes focus and is
            // dismissed with Escape, which is what this role tells assistive
            // technology to expect.
            .role(Role::Dialog)
            .occlude()
            .tab_group()
            .track_focus(&focus_handle)
            .key_context(CONTENT_CONTEXT)
            // Keep an Enter nothing inside acted on from an outer dialog's confirm.
            .on_key_down(crate::actions::claim_enter)
            .on_action(window.listener_for(&state, PopoverState::on_action_cancel))
            .when_some(self.content, |this, content| {
                this.child(state.update(cx, |state, cx| (content)(state, window, cx)))
            })
            .when(self.overlay_closable, |this| {
                this.on_mouse_down_out({
                    let state = state.clone();
                    move |_, window, cx| {
                        if !state.read(cx).has_nested_popup(cx) {
                            state.update(cx, |state, cx| state.dismiss(window, cx));
                            cx.notify(parent_view_id);
                            return;
                        }
                        // A popup opened from inside is drawn outside these
                        // bounds. A press outside it too closes it during this
                        // event; one inside it leaves it open, and is not a
                        // press outside the popover.
                        let state = state.clone();
                        window.defer(cx, move |window, cx| {
                            if !state.read(cx).has_nested_popup(cx) {
                                state.update(cx, |state, cx| state.dismiss(window, cx));
                                cx.notify(parent_view_id);
                            }
                        });
                    }
                })
            });
        popup.content(content).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, Context, Render, point, px};
    use std::{cell::RefCell, rc::Rc};

    /// Popover state lives in element state, which is collected as soon as it
    /// stops being rendered — a trigger scrolled out of a virtual list, a panel
    /// closed with its menu open. A registration that outlived it would leave
    /// the application believing a popup is open for the rest of the session.
    #[gpui::test]
    fn a_state_dropped_while_open_closes_the_deferred_context(cx: &mut gpui::TestAppContext) {
        let state = cx.update(|cx| {
            GlobalState::init(cx);
            let state = cx.new(|cx| PopoverState::new(false, cx));
            state.update(cx, |state, cx| state.set_open(true, cx));
            assert!(GlobalState::is_in_deferred_context(cx));
            state
        });

        cx.update(|_| drop(state));
        cx.update(|cx| assert!(!GlobalState::is_in_deferred_context(cx)));
    }

    #[gpui::test]
    fn open_state_registers_and_unregisters_deferred_context(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            GlobalState::init(cx);
            let state = cx.new(|cx| PopoverState::new(false, cx));

            state.update(cx, |state, cx| state.set_open(true, cx));
            assert!(state.read(cx).is_open());
            assert!(GlobalState::is_in_deferred_context(cx));

            state.update(cx, |state, cx| state.set_open(false, cx));
            assert!(!state.read(cx).is_open());
            assert!(!GlobalState::is_in_deferred_context(cx));
        });
    }

    struct PopoverHarness {
        changes: Rc<RefCell<Vec<bool>>>,
        default_open: bool,
    }

    struct KeyboardPopoverHarness {
        trigger_focus: FocusHandle,
        /// Holds the popover in an input's context, as a token in its text does.
        in_input: bool,
    }

    impl Render for KeyboardPopoverHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let popover = Popover::new("keyboard-popover")
                .trigger(
                    crate::Button::new("keyboard-trigger")
                        .track_focus(&self.trigger_focus)
                        .child("Open"),
                )
                .content(|_, _, _| {
                    div()
                        .debug_selector(|| "keyboard-popover-content".into())
                        .size(px(40.))
                });
            div()
                .when(self.in_input, |this| this.key_context("Input"))
                .child(popover)
        }
    }

    impl Render for PopoverHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let changes = self.changes.clone();
            Popover::new("base-popover")
                .default_open(self.default_open)
                .trigger_with(|_, _, _| div().child("Open").into_any_element())
                .content(|_, _, _| {
                    div()
                        .debug_selector(|| "base-popover-content".into())
                        .size(px(40.))
                })
                .on_open_change(move |open, _, _| changes.borrow_mut().push(*open))
        }
    }

    #[gpui::test]
    fn unstyled_popover_owns_pointer_open_and_outside_dismiss(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let changes = changes.clone();
            move |_, _| PopoverHarness {
                changes,
                default_open: false,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| assert!(window.focused(cx).is_none(), "nothing has focus yet"));

        cx.simulate_click(point(px(20.), px(10.)), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("base-popover-content").is_some());
        cx.update(|window, cx| assert!(window.focused(cx).is_some(), "the popover takes focus"));

        cx.simulate_click(point(px(300.), px(300.)), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("base-popover-content").is_none());
        assert_eq!(&*changes.borrow(), &[true, false]);
        // Nothing had focus when the popover opened, so nothing has it now, not the closed
        // popover's own handle.
        cx.update(|window, cx| {
            assert!(
                window.focused(cx).is_none(),
                "focus stays on {:?}",
                window.focused(cx)
            )
        });
    }

    struct NestedPopoverHarness;

    impl Render for NestedPopoverHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Popover::new("outer-popover")
                .trigger_with(|_, _, _| div().size(px(40.)).child("Open").into_any_element())
                .content(|_, _, _| {
                    div()
                        .debug_selector(|| "outer-popover-content".into())
                        .size(px(40.))
                        .child(
                            Popover::new("inner-popover")
                                .trigger_with(|_, _, _| {
                                    div()
                                        .debug_selector(|| "inner-popover-trigger".into())
                                        .size(px(20.))
                                        .into_any_element()
                                })
                                .content(|_, _, _| {
                                    div()
                                        .debug_selector(|| "inner-popover-content".into())
                                        .size(px(120.))
                                }),
                        )
                })
        }
    }

    /// A popup opened from inside a popover, such as a select's menu, is drawn
    /// outside the popover's bounds. A press in it is not a press outside the
    /// popover; a press outside both closes both.
    #[gpui::test]
    fn a_press_in_a_nested_popup_keeps_the_popover_open(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| NestedPopoverHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.simulate_click(point(px(20.), px(10.)), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let outer = cx
            .debug_bounds("outer-popover-content")
            .expect("the outer popover opens");

        let inner_trigger = cx
            .debug_bounds("inner-popover-trigger")
            .expect("the outer popover holds the inner trigger");
        cx.simulate_click(inner_trigger.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let inner = cx
            .debug_bounds("inner-popover-content")
            .expect("the inner popover opens");

        let in_inner_only = point(inner.right() - px(2.), inner.top() + px(2.));
        assert!(
            !outer.contains(&in_inner_only),
            "the press must land outside the outer popover's bounds"
        );
        cx.simulate_click(in_inner_only, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("inner-popover-content").is_some());
        assert!(
            cx.debug_bounds("outer-popover-content").is_some(),
            "a press in the nested popup must not dismiss the popover"
        );

        cx.simulate_click(point(px(300.), px(300.)), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("inner-popover-content").is_none());
        assert!(
            cx.debug_bounds("outer-popover-content").is_none(),
            "a press outside both closes both"
        );
    }

    #[gpui::test]
    fn default_open_renders_content_without_activation(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| PopoverHarness {
            changes: Rc::new(RefCell::new(Vec::new())),
            default_open: true,
        });
        // The first frame measures the trigger; the content shows in the one
        // it asks for.
        cx.update(|window, cx| assert_eq!(window.simulate_next_frame(cx), 1));
        assert!(cx.debug_bounds("base-popover-content").is_some());
    }

    /// A trigger that keeps "open" and "selected" apart, the way a downstream
    /// sidebar row does: it is selected when it is the current view, and open
    /// only while its popover is showing.
    #[derive(IntoElement)]
    struct RecordingTrigger {
        calls: Rc<RefCell<Vec<(&'static str, bool)>>>,
        selected: bool,
        open: bool,
    }

    impl Selectable for RecordingTrigger {
        fn selected(mut self, selected: bool) -> Self {
            self.calls.borrow_mut().push(("selected", selected));
            self.selected = selected;
            self
        }

        fn is_selected(&self) -> bool {
            self.selected
        }

        fn open(mut self, open: bool) -> Self {
            self.calls.borrow_mut().push(("open", open));
            self.open = open;
            self
        }

        fn is_open(&self) -> bool {
            self.open
        }
    }

    impl RenderOnce for RecordingTrigger {
        fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
            div().size(px(40.)).child("Open")
        }
    }

    struct RecordingTriggerHarness {
        calls: Rc<RefCell<Vec<(&'static str, bool)>>>,
    }

    impl Render for RecordingTriggerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Popover::new("recording-popover")
                .trigger(RecordingTrigger {
                    calls: self.calls.clone(),
                    selected: false,
                    open: false,
                })
                .content(|_, _, _| div().size(px(40.)))
        }
    }

    #[gpui::test]
    fn an_open_popover_tells_its_trigger_it_is_open_not_selected(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let calls = calls.clone();
            move |_, _| RecordingTriggerHarness { calls }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        calls.borrow_mut().clear();

        cx.simulate_click(point(px(20.), px(10.)), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let calls = calls.borrow();
        assert!(
            calls.contains(&("open", true)),
            "an open popover marks its trigger open, got {calls:?}"
        );
        assert!(
            !calls.iter().any(|(name, _)| *name == "selected"),
            "opening must not touch the trigger's own selection, got {calls:?}"
        );
    }

    #[gpui::test]
    fn keyboard_activation_opens_the_popover(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|_, cx| KeyboardPopoverHarness {
            trigger_focus: cx.focus_handle(),
            in_input: false,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, cx| {
            let focus = view.read(cx).trigger_focus.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(cx.debug_bounds("keyboard-popover-content").is_some());
    }

    /// Enter and Space toggle a popover from its button, open or closed.
    #[gpui::test]
    fn enter_and_space_toggle_from_a_button_trigger(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        for (key, in_input) in [
            ("enter", false),
            ("space", false),
            ("enter", true),
            ("space", true),
        ] {
            let (view, cx) = cx.add_window_view(|_, cx| KeyboardPopoverHarness {
                trigger_focus: cx.focus_handle(),
                in_input,
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            for open in [true, false] {
                cx.update(|window, cx| {
                    view.read(cx).trigger_focus.clone().focus(window, cx);
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                cx.simulate_keystrokes(key);
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                assert_eq!(
                    cx.debug_bounds("keyboard-popover-content").is_some(),
                    open,
                    "{key}, in an input: {in_input}"
                );
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Field {
        Input,
        Textarea,
        Editor,
    }

    struct InputTriggerHarness {
        input: gpui::Entity<crate::input::InputState>,
        textarea: gpui::Entity<crate::input::TextareaState>,
        editor: gpui::Entity<crate::input::EditorState>,
        field: Field,
        default_open: bool,
        dialog: Option<FocusHandle>,
        changes: Rc<RefCell<Vec<bool>>>,
        confirms: Rc<RefCell<usize>>,
    }

    impl InputTriggerHarness {
        fn focus(&self, cx: &App) -> FocusHandle {
            match self.field {
                Field::Input => self.input.focus_handle(cx),
                Field::Textarea => self.textarea.focus_handle(cx),
                Field::Editor => self.editor.focus_handle(cx),
            }
        }

        fn text(&self, cx: &App) -> String {
            match self.field {
                Field::Input => self.input.read(cx).value(),
                Field::Textarea => self.textarea.read(cx).value(),
                Field::Editor => self.editor.read(cx).value(),
            }
            .to_string()
        }
    }

    impl Render for InputTriggerHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let changes = self.changes.clone();
            let trigger = match self.field {
                Field::Input => crate::Input::new(&self.input).into_any_element(),
                Field::Textarea => crate::Textarea::new(&self.textarea).into_any_element(),
                Field::Editor => crate::Editor::new(&self.editor).into_any_element(),
            };
            let popover = Popover::new("input-popover")
                .default_open(self.default_open)
                .trigger_with(move |_, _, _| {
                    div()
                        .w(px(200.))
                        .h(px(60.))
                        .child(trigger)
                        .into_any_element()
                })
                .content(|_, _, _| div().size(px(40.)))
                .on_open_change(move |open, _, _| changes.borrow_mut().push(*open));
            let Some(focus) = self.dialog.clone() else {
                return popover.into_any_element();
            };
            let confirms = self.confirms.clone();
            crate::Dialog::new(cx)
                .open(true)
                .focus_handle(focus)
                .on_ok(move |_, _, _| {
                    *confirms.borrow_mut() += 1;
                    false
                })
                .popup(popover)
                .into_any_element()
        }
    }

    /// Presses keys in a text input that is a popover's trigger. Returns its
    /// text, the popover's open changes and the confirms of the dialog around it.
    fn press_in_trigger(
        field: Field,
        readonly: bool,
        default_open: bool,
        in_dialog: bool,
        keys: &[&str],
        cx: &mut gpui::TestAppContext,
    ) -> (String, Vec<bool>, usize) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| InputTriggerHarness {
            input: cx.new(|cx| crate::input::InputState::new(window, cx).readonly(readonly)),
            textarea: cx.new(|cx| crate::input::TextareaState::new(window, cx).readonly(readonly)),
            editor: cx.new(|cx| crate::input::EditorState::new(window, cx).readonly(readonly)),
            field,
            default_open,
            dialog: in_dialog.then(|| cx.focus_handle()),
            changes: Rc::default(),
            confirms: Rc::default(),
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        };
        draw(cx);
        cx.update(|window, cx| view.read(cx).focus(cx).focus(window, cx));
        draw(cx);
        for key in keys {
            cx.simulate_keystrokes(key);
            draw(cx);
        }
        view.read_with(cx, |view, cx| {
            (
                view.text(cx),
                view.changes.borrow().clone(),
                *view.confirms.borrow(),
            )
        })
    }

    const TYPING: [&str; 4] = ["a", "space", "b", "enter"];

    #[gpui::test]
    fn an_input_trigger_keeps_enter_and_space(cx: &mut gpui::TestAppContext) {
        for (field, text) in [
            (Field::Input, "a b"),
            (Field::Textarea, "a b\n"),
            (Field::Editor, "a b\n"),
        ] {
            for open in [false, true] {
                assert_eq!(
                    press_in_trigger(field, false, open, false, &TYPING, cx),
                    (text.to_string(), vec![], 0),
                    "{field:?}, open: {open}"
                );
            }
        }
    }

    /// The dialog's confirm bubbles through the popover's handler.
    #[gpui::test]
    fn enter_in_an_input_trigger_confirms_the_dialog_around_it(cx: &mut gpui::TestAppContext) {
        for open in [false, true] {
            assert_eq!(
                press_in_trigger(Field::Input, false, open, true, &TYPING, cx),
                ("a b".to_string(), vec![], 1),
                "open: {open}"
            );
        }
    }

    /// A read-only input has no use for the keys, so a picker field opens with them.
    #[gpui::test]
    fn enter_and_space_toggle_from_a_read_only_input_trigger(cx: &mut gpui::TestAppContext) {
        for field in [Field::Input, Field::Textarea, Field::Editor] {
            for open in [false, true] {
                for in_dialog in [false, true] {
                    for key in ["enter", "space"] {
                        assert_eq!(
                            press_in_trigger(field, true, open, in_dialog, &[key], cx),
                            (String::new(), vec![!open], 0),
                            "{field:?}, open: {open}, in dialog: {in_dialog}, {key}"
                        );
                    }
                }
            }
        }
    }

    struct FocusRestoreHarness {
        root: FocusHandle,
        opener: FocusHandle,
        inner: FocusHandle,
        show_opener: bool,
        /// `Some` controls the popover; `None` leaves it to its trigger.
        open: Option<bool>,
        _focus_lost: Option<Subscription>,
    }

    impl Render for FocusRestoreHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let inner = self.inner.clone();
            div()
                .size_full()
                .track_focus(&self.root)
                .child(
                    Popover::new("focus-restore-popover")
                        .when_some(self.open, |this, open| this.open(open))
                        .track_focus(&self.inner)
                        .trigger(RecordingTrigger {
                            calls: Rc::default(),
                            selected: false,
                            open: false,
                        })
                        .content(move |_, _, _| div().track_focus(&inner).size(px(40.))),
                )
                .when(self.show_opener, |this| {
                    this.child(div().track_focus(&self.opener).size(px(20.)))
                })
        }
    }

    /// Closes a popover whose opener left the tree while it was open, or that
    /// opened with nothing focused, and returns whether the root, which is what
    /// the focus-lost listener focuses, has focus afterwards, and whether
    /// anything has.
    fn focus_after_close(
        controlled: bool,
        opener_focused: bool,
        recover: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (bool, bool) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| FocusRestoreHarness {
            root: cx.focus_handle(),
            opener: cx.focus_handle(),
            inner: cx.focus_handle(),
            show_opener: true,
            open: controlled.then_some(false),
            _focus_lost: recover.then(|| {
                cx.on_focus_lost(window, |this: &mut FocusRestoreHarness, window, cx| {
                    this.root.clone().focus(window, cx)
                })
            }),
        });
        let update = |cx: &mut gpui::VisualTestContext, change: fn(&mut FocusRestoreHarness)| {
            view.update(cx, |this, cx| {
                change(this);
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        update(cx, |_| {});
        if opener_focused {
            cx.update(|window, cx| view.read(cx).opener.clone().focus(window, cx));
            update(cx, |_| {});
        }

        if controlled {
            update(cx, |this| this.open = Some(true));
        } else {
            cx.simulate_click(point(px(20.), px(10.)), Default::default());
            update(cx, |_| {});
        }
        assert!(cx.update(|window, cx| view.read(cx).inner.is_focused(window)));

        if opener_focused {
            update(cx, |this| this.show_opener = false);
        }
        if controlled {
            update(cx, |this| this.open = Some(false));
        } else {
            cx.simulate_keystrokes("escape");
            update(cx, |_| {});
        }
        cx.update(|window, cx| {
            (
                view.read(cx).root.is_focused(window),
                window.focused(cx).is_some(),
            )
        })
    }

    /// A handle outside the tree drops every key event, so focus must not go
    /// back to an opener that is gone, nor stay on the closed popover.
    #[gpui::test]
    fn closing_does_not_restore_focus_to_a_removed_opener(cx: &mut gpui::TestAppContext) {
        for controlled in [false, true] {
            assert_eq!(
                focus_after_close(controlled, true, false, cx),
                (false, false),
                "controlled: {controlled}"
            );
        }
    }

    /// A controlled popover moves focus after the frame that dropped its
    /// content, when a focus-lost listener has already found focus a new place.
    #[gpui::test]
    fn closing_keeps_the_focus_a_focus_lost_listener_recovered(cx: &mut gpui::TestAppContext) {
        for controlled in [false, true] {
            for opener_focused in [false, true] {
                assert_eq!(
                    focus_after_close(controlled, opener_focused, true, cx),
                    (true, true),
                    "controlled: {controlled}, opener focused: {opener_focused}"
                );
            }
        }
    }
}
