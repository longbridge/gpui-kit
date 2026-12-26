use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, Element, ElementId, FocusHandle, InteractiveElement,
    Interactivity, IntoElement, MouseButton, ParentElement, Refineable as _, RenderOnce, Role,
    SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Toggled, Window,
    div, prelude::FluentBuilder as _, relative,
};
use smallvec::SmallVec;

use crate::{
    StateStyle, StyledExt as _, TestSupportExt as _,
    toggle_group::{ItemPart, ToggleElement, ToggleEntry, is_in_group},
};

type ChangeHandler = Rc<dyn Fn(bool, &ClickEvent, &mut Window, &mut App)>;

/// An unstyled, controlled toggle button.
///
/// This primitive owns activation, focus, and accessibility behavior. The
/// application owns all layout, visual states, sizes, and variants.
#[derive(IntoElement)]
pub struct Toggle {
    base: Stateful<Div>,
    style: StyleRefinement,
    semantic_styles: ToggleStyles,
    pressed: bool,
    disabled: bool,
    children: SmallVec<[AnyElement; 2]>,
    on_change: Option<ChangeHandler>,
    accessibility_label: Option<SharedString>,
    tab_index: isize,
    tab_stop: bool,
    tracked_focus: Option<FocusHandle>,
}

/// Semantic root styles supported by [`Toggle`].
#[derive(Default)]
pub struct ToggleStyles {
    pressed: StyleRefinement,
    disabled: StyleRefinement,
}

impl ToggleStyles {
    pub fn pressed(mut self, build: impl FnOnce(StateStyle) -> StateStyle) -> Self {
        self.pressed
            .refine(&build(StateStyle::default()).into_refinement());
        self
    }

    pub fn disabled(mut self, build: impl FnOnce(StateStyle) -> StateStyle) -> Self {
        self.disabled
            .refine(&build(StateStyle::default()).into_refinement());
        self
    }
}

impl Toggle {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div().id(id.into()),
            style: StyleRefinement::default(),
            semantic_styles: ToggleStyles::default(),
            pressed: false,
            disabled: false,
            children: SmallVec::new(),
            on_change: None,
            accessibility_label: None,
            tab_index: 0,
            tab_stop: true,
            tracked_focus: None,
        }
    }

    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed = pressed;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Configures application-owned styles for the toggle's semantic states.
    pub fn styles(mut self, build: impl FnOnce(ToggleStyles) -> ToggleStyles) -> Self {
        self.semantic_styles = build(self.semantic_styles);
        self
    }

    /// Layers the active states onto the instance style in place. A toggle renders
    /// once, so it needs no copy of its style.
    fn resolved_style(&mut self) -> &StyleRefinement {
        crate::state_style::refine_active_states(
            &mut self.style,
            [
                self.pressed.then_some(&self.semantic_styles.pressed),
                self.disabled.then_some(&self.semantic_styles.disabled),
            ]
            .into_iter()
            .flatten(),
        );
        &self.style
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Handles a request to change the controlled pressed state.
    pub fn on_change(
        mut self,
        handler: impl Fn(bool, &ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }

    pub fn tab_index(mut self, tab_index: isize) -> Self {
        self.tab_index = tab_index;
        self
    }

    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    pub fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.tracked_focus = Some(focus_handle.clone());
        self
    }
}

impl Styled for Toggle {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Toggle {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl InteractiveElement for Toggle {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Toggle {}

/// Place `focus_handle` in the tab order. Each setter locks the map that all
/// handles share, so a render leaves out the ones that change nothing.
fn with_tab_order(mut focus_handle: FocusHandle, tab_index: isize, tab_stop: bool) -> FocusHandle {
    if focus_handle.tab_index != tab_index {
        focus_handle = focus_handle.tab_index(tab_index);
    }
    if focus_handle.tab_stop != tab_stop {
        focus_handle = focus_handle.tab_stop(tab_stop);
    }
    focus_handle
}

impl RenderOnce for Toggle {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.resolved_style();
        let focus_handle = self.tracked_focus.unwrap_or_else(|| {
            let id = Element::id(&self.base).expect("a toggle has an id");
            window
                .use_keyed_state(id, cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let pressed = self.pressed;
        let disabled = self.disabled;
        let on_change = self.on_change;

        // The enclosing toggle group, if any, owns the single tab stop and the
        // arrow keys. It chooses after its toggles have laid out, and then only
        // the chosen one becomes a stop.
        let in_group = is_in_group();
        let (tab_index, tab_stop) = if in_group {
            (0, false)
        } else {
            (self.tab_index, self.tab_stop)
        };
        let focus_handle = with_tab_order(focus_handle, tab_index, tab_stop && !disabled);
        // Keep the current focus in the dispatch tree when activation disables
        // this control, so Tab can still leave in either direction.
        let focusable = !disabled || focus_handle.is_focused(window);

        let base = self
            .base
            .test_support()
            .when(focusable, |this| this.track_focus(&focus_handle));
        let entry = (in_group && focusable).then_some(ToggleEntry {
            focus_handle,
            pressed,
            disabled,
            tab_stop: self.tab_stop,
        });
        let part = ItemPart::new(disabled, entry);

        let root = base
            .role(Role::Button)
            // Match Button's neutral control geometry: a fixed-size toggle
            // centers ordinary content, while callers still own its size,
            // spacing and visual treatment.
            .flex()
            .items_center()
            .justify_center()
            .line_height(relative(1.))
            .aria_toggled(if pressed {
                Toggled::True
            } else {
                Toggled::False
            })
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when(disabled, |this| {
                this.on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
            })
            .when_some(
                (!disabled).then_some(on_change).flatten(),
                |this, on_change| {
                    this.on_key_down(crate::actions::claim_enter).on_click(
                        move |event, window, cx| {
                            on_change(!pressed, event, window, cx);
                        },
                    )
                },
            )
            .children(self.children)
            .refine_style(&self.style);

        // Inside of the observation, so that it sees the disabled state too.
        #[cfg(feature = "test-support")]
        {
            root.map_inner(|root| ToggleElement::new(part, root))
        }
        #[cfg(not(feature = "test-support"))]
        {
            ToggleElement::new(part, root)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ElementExt as _;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        sync::{Arc, Mutex},
    };

    use gpui::{
        Context, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Render, TestAppContext,
        VisualTestContext, accesskit, canvas, point, px,
    };

    struct Harness {
        pressed: bool,
        disabled: bool,
        changes: Rc<RefCell<Vec<bool>>>,
        keyboard_changes: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let changes = self.changes.clone();
            let keyboard_changes = self.keyboard_changes.clone();
            Toggle::new("toggle")
                .pressed(self.pressed)
                .disabled(self.disabled)
                .size(px(100.))
                .on_change(move |pressed, event, _, _| {
                    changes.borrow_mut().push(pressed);
                    if matches!(event, ClickEvent::Keyboard(_)) {
                        keyboard_changes.set(keyboard_changes.get() + 1);
                    }
                })
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        pressed: bool,
        disabled: bool,
    ) -> (
        &mut VisualTestContext,
        Rc<RefCell<Vec<bool>>>,
        Rc<Cell<usize>>,
    ) {
        let changes = Rc::new(RefCell::new(Vec::new()));
        let keyboard_changes = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let changes = changes.clone();
            let keyboard_changes = keyboard_changes.clone();
            move |_, _| Harness {
                pressed,
                disabled,
                changes,
                keyboard_changes,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, changes, keyboard_changes)
    }

    #[gpui::test]
    fn pointer_requests_inverse_controlled_state_once(cx: &mut TestAppContext) {
        for (pressed, expected) in [(false, true), (true, false)] {
            let (cx, changes, _) = harness(cx, pressed, false);
            cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
            assert_eq!(changes.borrow().as_slice(), &[expected]);
        }
    }

    #[gpui::test]
    fn enter_and_space_use_one_native_keyboard_click_each(cx: &mut TestAppContext) {
        let (cx, changes, keyboard_changes) = harness(cx, false, false);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        changes.borrow_mut().clear();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        for key in ["enter", "space"] {
            let keystroke = Keystroke::parse(key).unwrap();
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke });
        }
        assert_eq!(changes.borrow().as_slice(), &[true, true]);
        assert_eq!(keyboard_changes.get(), 2);
    }

    #[gpui::test]
    fn disabled_toggle_is_inert(cx: &mut TestAppContext) {
        let (cx, changes, _) = harness(cx, false, true);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        cx.simulate_keystrokes("enter space");
        assert!(changes.borrow().is_empty());
    }

    #[gpui::test]
    fn fixed_height_toggle_centers_ordinary_child_geometry(cx: &mut TestAppContext) {
        type Captured = Arc<
            Mutex<(
                Option<gpui::Bounds<gpui::Pixels>>,
                Option<gpui::Bounds<gpui::Pixels>>,
            )>,
        >;

        struct AlignmentProbe(Captured);

        impl Render for AlignmentProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let root_capture = self.0.clone();
                let child_capture = self.0.clone();
                Toggle::new("alignment-toggle")
                    .w(px(120.))
                    .h(px(40.))
                    .child(
                        div()
                            .w(px(48.))
                            .h(px(12.))
                            .on_prepaint(move |bounds, _, _| {
                                child_capture.lock().unwrap().1 = Some(bounds);
                            }),
                    )
                    .on_prepaint(move |bounds, _, _| {
                        root_capture.lock().unwrap().0 = Some(bounds);
                    })
            }
        }

        let captured = Arc::new(Mutex::new((None, None)));
        let (_, context) = cx.add_window_view({
            let captured = captured.clone();
            move |_, _| AlignmentProbe(captured)
        });
        context.update(|window, cx| window.draw(cx).clear(cx));

        let (root, child) = *captured.lock().unwrap();
        assert_eq!(
            child.expect("child bounds").center(),
            root.expect("toggle bounds").center()
        );
    }

    #[test]
    fn state_styling_and_children_are_application_owned() {
        let _ = Toggle::new("styled")
            .child("Label")
            .styles(|styles| {
                styles
                    .pressed(|style| style.opacity(0.8))
                    .disabled(|style| style.opacity(0.5))
            })
            .hover(|style| style.opacity(0.9))
            .active(|style| style.opacity(0.8))
            .focus_visible(|style| style.opacity(0.7));
    }

    #[test]
    fn semantic_root_styles_follow_toggle_priority() {
        let styled = |toggle: Toggle| {
            toggle.styles(|styles| {
                styles
                    .pressed(|style| style.opacity(0.8))
                    .disabled(|style| style.opacity(0.5))
            })
        };

        assert_eq!(styled(Toggle::new("normal")).resolved_style().opacity, None);
        assert_eq!(
            styled(Toggle::new("pressed").pressed(true))
                .resolved_style()
                .opacity,
            Some(0.8)
        );
        assert_eq!(
            styled(Toggle::new("pressed-disabled").pressed(true).disabled(true))
                .resolved_style()
                .opacity,
            Some(0.5)
        );
        assert_eq!(
            styled(
                Toggle::new("state-over-instance")
                    .pressed(true)
                    .disabled(true)
                    .opacity(0.9),
            )
            .resolved_style()
            .opacity,
            Some(0.5)
        );
    }

    #[gpui::test]
    fn accessibility_exposes_button_role_toggled_state_and_action(cx: &mut TestAppContext) {
        type Captured = Arc<Mutex<Option<(accesskit::Node, accesskit::Node)>>>;
        struct Probe(Captured);
        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let captured = self.0.clone();
                canvas(
                    move |_, window, cx| {
                        let mut info = |toggle: Toggle| {
                            let mut node = accesskit::Node::new(Role::Button);
                            toggle
                                .render(window, cx)
                                .into_element()
                                .write_a11y_info(&mut node);
                            node
                        };
                        let enabled = info(
                            Toggle::new("enabled")
                                .pressed(true)
                                .accessibility_label("Bold")
                                .accessibility_id("format.bold")
                                .on_change(|_, _, _, _| {}),
                        );
                        let disabled = info(
                            Toggle::new("disabled")
                                .disabled(true)
                                .on_change(|_, _, _, _| {}),
                        );
                        *captured.lock().unwrap() = Some((enabled, disabled));
                    },
                    |_, _, _, _| {},
                )
            }
        }
        let captured: Captured = Arc::new(Mutex::new(None));
        let result = captured.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Probe(captured));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let (enabled, disabled) = result.lock().unwrap().take().unwrap();
        assert_eq!(enabled.role(), Role::Button);
        assert_eq!(enabled.label(), Some("Bold"));
        assert_eq!(enabled.author_id(), Some("format.bold"));
        assert_eq!(enabled.toggled(), Some(Toggled::True));
        assert!(enabled.supports_action(accesskit::Action::Click));
        assert_eq!(disabled.toggled(), Some(Toggled::False));
        assert!(!disabled.supports_action(accesskit::Action::Click));
    }
}
