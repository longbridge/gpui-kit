use std::{cell::RefCell, thread::LocalKey};

use gpui::{
    AnyElement, App, Axis, Div, ElementId, FocusHandle, InteractiveElement, Interactivity,
    IntoElement, KeyDownEvent, ParentElement, RenderOnce, Role, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, accesskit, div,
    prelude::FluentBuilder as _,
};
use smallvec::SmallVec;

use crate::{
    StyledExt as _,
    roving_focus::{
        RovingEntry, RovingFocusScope, RovingRegistry, RovingRegistryRef, RovingStack, Step,
        move_focus,
    },
};

/// An unstyled container for a set of toggle elements.
///
/// Which toggles are pressed stays with the application. The group supplies
/// the toolbar semantics and moves keyboard focus between its toggles:
///
/// - The group is one tab stop. `Tab` enters it on the pressed toggle (the
///   first of several, or the first enabled toggle when none is pressed) and
///   leaves it with the next `Tab`.
/// - Left and Right move focus to the previous or next enabled toggle, wrapping
///   at either end; in a right-to-left layout the next toggle sits to the left.
///   A vertical group ([`ToggleGroup::axis`]) uses Up and Down instead.
/// - Home and End move focus to the first and last enabled toggle.
/// - Enter and Space press the focused toggle. Moving focus never does.
/// - Disabled toggles are skipped and never take focus from the keyboard.
///
/// Inside a group, the group decides each toggle's tab stop: `tab_index` and
/// `tab_stop` set on a toggle apply only to a standalone toggle.
///
/// Inside a [`Toolbar`](crate::Toolbar) the toolbar owns the arrow keys, so the
/// group steps aside and each toggle is an item of the toolbar like any other.
#[derive(IntoElement)]
pub struct ToggleGroup {
    id: ElementId,
    base: Stateful<Div>,
    style: StyleRefinement,
    axis: Axis,
    children: SmallVec<[AnyElement; 4]>,
}

impl ToggleGroup {
    pub fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            base: div().id(id.clone()),
            id,
            style: StyleRefinement::default(),
            axis: Axis::Horizontal,
            children: SmallVec::new(),
        }
    }

    /// Sets the semantic axis of the group: horizontal (Left/Right, the
    /// default) or vertical (Up/Down). Assistive technology hears the same
    /// orientation.
    pub fn axis(mut self, axis: Axis) -> Self {
        self.axis = axis;
        self
    }
}

/// A toggle registered with its group during the group's layout.
pub(crate) struct ToggleEntry {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) pressed: bool,
    pub(crate) disabled: bool,
}

impl RovingEntry for ToggleEntry {
    fn stack() -> &'static LocalKey<RovingStack<Self>> {
        &TOGGLE_GROUP_STACK
    }

    fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    fn is_selected(&self) -> bool {
        self.pressed
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }
}

pub(crate) type ToggleRegistry = RovingRegistry<ToggleEntry>;

thread_local! {
    static TOGGLE_GROUP_STACK: RovingStack<ToggleEntry> = const { RefCell::new(Vec::new()) };
}

impl Styled for ToggleGroup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for ToggleGroup {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl InteractiveElement for ToggleGroup {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for ToggleGroup {}

impl RenderOnce for ToggleGroup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let axis = self.axis;
        // The registry outlives the frame so the key handler sees the toggles
        // rendered last, in the order the user sees them.
        let registry = (!ToggleRegistry::is_suspended()).then(|| {
            window
                .use_keyed_state(self.id, cx, |_, _| {
                    RovingRegistryRef::<ToggleEntry>::default()
                })
                .read(cx)
                .clone()
        });

        RovingFocusScope::new(
            registry.clone(),
            self.base
                .role(Role::Toolbar)
                .aria_orientation(match axis {
                    Axis::Horizontal => accesskit::Orientation::Horizontal,
                    Axis::Vertical => accesskit::Orientation::Vertical,
                })
                .when_some(registry, |this, registry| {
                    this.on_key_down(move |event: &KeyDownEvent, window, cx| {
                        if window.default_prevented() {
                            return;
                        }
                        if let Some(step) = Step::from_keystroke(axis, &event.keystroke, cx) {
                            move_focus(&registry, step, window, cx);
                        }
                    })
                })
                .children(self.children)
                .refine_style(&self.style)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Toggle, Toolbar};
    use gpui::{Context, Render, TestAppContext, VisualTestContext, px};
    use std::rc::Rc;

    type Changes = Rc<RefCell<Vec<(usize, bool)>>>;

    /// Four toggles between two plain focus stops.
    struct Harness {
        axis: Axis,
        pressed: Vec<usize>,
        disabled: Vec<usize>,
        changes: Changes,
        before: FocusHandle,
        toggles: [FocusHandle; 4],
        after: FocusHandle,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let toggles = self.toggles.iter().enumerate().map(|(ix, handle)| {
                let changes = self.changes.clone();
                let entity = cx.entity();
                Toggle::new(("toggle", ix))
                    .size(px(20.))
                    .track_focus(handle)
                    .pressed(self.pressed.contains(&ix))
                    .disabled(self.disabled.contains(&ix))
                    // Explicit settings must not split the group's single stop.
                    .tab_index(5)
                    .tab_stop(true)
                    .on_change(move |pressed, _, _, cx| {
                        changes.borrow_mut().push((ix, pressed));
                        entity.update(cx, |this, cx| {
                            this.pressed.retain(|&other| other != ix);
                            if pressed {
                                this.pressed.push(ix);
                            }
                            cx.notify();
                        });
                    })
            });
            div()
                .child(div().id("before").size(px(10.)).track_focus(&self.before))
                // Toggles nested in a wrapper still belong to the group.
                .child(
                    ToggleGroup::new("group")
                        .axis(self.axis)
                        .child(div().children(toggles)),
                )
                .child(div().id("after").size(px(10.)).track_focus(&self.after))
        }
    }

    struct Fixture<'a> {
        cx: &'a mut VisualTestContext,
        changes: Changes,
        before: FocusHandle,
        toggles: [FocusHandle; 4],
        after: FocusHandle,
    }

    impl Fixture<'_> {
        /// Draw, then draw the frame the group asks for when its stop changed.
        fn settle(&mut self) {
            settle(self.cx);
        }

        /// What `Tab` and `Shift-Tab` do; the window root binds the keys.
        fn tab(&mut self) {
            self.cx.update(|window, cx| window.focus_next(cx));
            self.settle();
        }

        fn shift_tab(&mut self) {
            self.cx.update(|window, cx| window.focus_prev(cx));
            self.settle();
        }

        fn focus(&mut self, ix: usize) {
            let toggle = self.toggles[ix].clone();
            self.cx.update(|window, cx| toggle.focus(window, cx));
            self.settle();
        }

        fn focused(&mut self) -> Option<usize> {
            let toggles = self.toggles.clone();
            self.cx
                .update(|window, _| toggles.iter().position(|it| it.is_focused(window)))
        }

        /// The toggle that has focus after a key press.
        fn focus_after(&mut self, keys: &str) -> Option<usize> {
            self.cx.simulate_keystrokes(keys);
            self.settle();
            self.focused()
        }

        /// A full key press: GPUI activates a focused element on release.
        fn press(&mut self, key: &'static str) {
            self.cx.simulate_keystrokes(key);
            self.cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
            });
            self.settle();
        }
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }

    /// Focus starts on the stop before the group.
    fn fixture<'a>(
        cx: &'a mut TestAppContext,
        axis: Axis,
        pressed: &[usize],
        disabled: &[usize],
    ) -> Fixture<'a> {
        let changes = Changes::default();
        let (view, cx) = cx.add_window_view({
            let changes = changes.clone();
            let (pressed, disabled) = (pressed.to_vec(), disabled.to_vec());
            move |window, cx| {
                let before = cx.focus_handle().tab_stop(true);
                before.focus(window, cx);
                Harness {
                    axis,
                    pressed,
                    disabled,
                    changes,
                    before,
                    toggles: [(); 4].map(|_| cx.focus_handle()),
                    after: cx.focus_handle().tab_stop(true),
                }
            }
        });
        let (before, toggles, after) = view.read_with(cx, |this, _| {
            (
                this.before.clone(),
                this.toggles.clone(),
                this.after.clone(),
            )
        });
        settle(cx);
        Fixture {
            cx,
            changes,
            before,
            toggles,
            after,
        }
    }

    #[gpui::test]
    fn tab_enters_on_the_pressed_toggle_and_leaves_with_one_press(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[1, 3], &[]);
        f.tab();
        assert_eq!(f.focused(), Some(1), "the first pressed toggle");
        f.tab();
        f.cx.update(|window, _| assert!(f.after.is_focused(window)));

        f.shift_tab();
        assert_eq!(f.focused(), Some(1), "and one stop going back");
        f.shift_tab();
        f.cx.update(|window, _| assert!(f.before.is_focused(window)));
    }

    #[gpui::test]
    fn without_a_pressed_toggle_the_first_enabled_toggle_is_the_stop(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[], &[0]);
        f.tab();
        assert_eq!(f.focused(), Some(1));
        f.tab();
        f.cx.update(|window, _| assert!(f.after.is_focused(window)));
    }

    #[gpui::test]
    fn a_disabled_pressed_toggle_is_not_the_stop(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[2], &[2]);
        f.tab();
        assert_eq!(f.focused(), Some(0));
        f.tab();
        f.cx.update(|window, _| assert!(f.after.is_focused(window)));
    }

    #[gpui::test]
    fn arrows_move_focus_skip_disabled_toggles_and_wrap(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[0], &[2]);
        f.focus(0);
        assert_eq!(f.focus_after("right"), Some(1));
        assert_eq!(f.focus_after("right"), Some(3), "skips the disabled toggle");
        assert_eq!(
            f.focus_after("right"),
            Some(0),
            "wraps past the last toggle"
        );
        assert_eq!(
            f.focus_after("left"),
            Some(3),
            "wraps before the first toggle"
        );
        assert_eq!(f.focus_after("left"), Some(1), "skips it going back too");
        assert_eq!(
            f.focus_after("down"),
            Some(1),
            "Down is not a horizontal key"
        );
        assert_eq!(f.focus_after("up"), Some(1), "neither is Up");
    }

    #[gpui::test]
    fn moving_inside_the_group_keeps_it_a_single_stop(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[1], &[]);
        f.tab();
        assert_eq!(f.focus_after("right"), Some(2));
        f.shift_tab();
        f.cx.update(|window, _| assert!(f.before.is_focused(window)));

        f.tab();
        assert_eq!(f.focus_after("left"), Some(0), "back in on the pressed one");
        f.tab();
        f.cx.update(|window, _| assert!(f.after.is_focused(window)));
    }

    #[gpui::test]
    fn moving_focus_does_not_press_but_enter_and_space_do(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[0], &[]);
        f.focus(0);
        assert_eq!(f.focus_after("right"), Some(1));
        assert_eq!(f.focus_after("end"), Some(3));
        assert_eq!(f.focus_after("home left left"), Some(2));
        assert!(f.changes.borrow().is_empty(), "moving presses nothing");

        f.press("space");
        f.press("enter");
        assert_eq!(*f.changes.borrow(), vec![(2, true), (2, false)]);
        assert_eq!(f.focused(), Some(2), "pressing keeps focus where it is");
    }

    #[gpui::test]
    fn home_and_end_reach_the_outer_enabled_toggles(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[1], &[0]);
        f.focus(1);
        assert_eq!(f.focus_after("end"), Some(3));
        assert_eq!(f.focus_after("home"), Some(1));
    }

    #[gpui::test]
    fn a_vertical_group_moves_with_up_and_down(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Vertical, &[0], &[]);
        f.focus(0);
        assert_eq!(f.focus_after("down"), Some(1));
        assert_eq!(f.focus_after("up up"), Some(3));
        assert_eq!(f.focus_after("left"), Some(3), "Left is not a vertical key");
        assert_eq!(f.focus_after("right"), Some(3), "neither is Right");
    }

    #[gpui::test]
    fn left_and_right_follow_the_global_rtl_direction(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[0], &[]);
        f.cx.update(|_, cx| crate::LayoutDirection::Rtl.set_global(cx));
        f.focus(0);
        assert_eq!(f.focus_after("left"), Some(1), "the next toggle is left");
        assert_eq!(f.focus_after("right"), Some(0));
    }

    #[gpui::test]
    fn keys_with_modifiers_are_left_alone(cx: &mut TestAppContext) {
        let mut f = fixture(cx, Axis::Horizontal, &[1], &[]);
        f.focus(1);
        for key in ["shift-right", "ctrl-right", "alt-left", "cmd-end"] {
            assert_eq!(f.focus_after(key), Some(1), "{key} must not move focus");
        }
        assert_eq!(f.focus_after("right"), Some(2), "the plain key does");
    }

    /// A toolbar with a control on each side of a toggle group.
    struct ToolbarHarness {
        leading: FocusHandle,
        toggles: [FocusHandle; 4],
        trailing: FocusHandle,
    }

    impl Render for ToolbarHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Toolbar::new("toolbar")
                .child(div().id("leading").size(px(10.)).track_focus(&self.leading))
                .child(
                    ToggleGroup::new("group").children(self.toggles.iter().enumerate().map(
                        |(ix, handle)| {
                            Toggle::new(("toggle", ix))
                                .size(px(20.))
                                .track_focus(handle)
                                .pressed(ix == 1)
                                .disabled(ix == 2)
                        },
                    )),
                )
                .child(
                    div()
                        .id("trailing")
                        .size(px(10.))
                        .track_focus(&self.trailing),
                )
        }
    }

    #[gpui::test]
    fn a_toolbar_moves_through_the_group_and_past_it(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let leading = cx.focus_handle().tab_stop(true);
            leading.focus(window, cx);
            ToolbarHarness {
                leading,
                toggles: [(); 4].map(|_| cx.focus_handle()),
                trailing: cx.focus_handle().tab_stop(true),
            }
        });
        let stops = view.read_with(cx, |this, _| {
            let [first, second, _, fourth] = this.toggles.clone();
            [
                ("leading", this.leading.clone()),
                ("toggle 0", first),
                ("toggle 1", second),
                ("toggle 3", fourth),
                ("trailing", this.trailing.clone()),
            ]
        });
        settle(cx);
        let focused = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                stops
                    .iter()
                    .find(|(_, handle)| handle.is_focused(window))
                    .map(|(name, _)| *name)
            })
        };

        // The toolbar owns the arrow keys: the group neither traps focus nor
        // skips a toggle, and wrapping happens at the ends of the toolbar.
        for expected in ["toggle 0", "toggle 1", "toggle 3", "trailing", "leading"] {
            cx.simulate_keystrokes("right");
            settle(cx);
            assert_eq!(focused(cx), Some(expected));
        }
        for expected in ["trailing", "toggle 3", "toggle 1", "toggle 0", "leading"] {
            cx.simulate_keystrokes("left");
            settle(cx);
            assert_eq!(focused(cx), Some(expected));
        }
    }

    /// Standalone toggles on both sides of a group in the same window.
    struct StandaloneHarness {
        first: FocusHandle,
        second: FocusHandle,
        third: FocusHandle,
    }

    impl Render for StandaloneHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(Toggle::new("first").size(px(20.)).track_focus(&self.first))
                .child(ToggleGroup::new("group").child(Toggle::new("grouped").disabled(true)))
                .child(
                    Toggle::new("second")
                        .size(px(20.))
                        .track_focus(&self.second),
                )
                .child(
                    Toggle::new("third")
                        .size(px(20.))
                        .track_focus(&self.third)
                        .tab_stop(false),
                )
        }
    }

    #[gpui::test]
    fn toggles_outside_a_group_keep_their_own_tab_stops(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let first = cx.focus_handle();
            first.focus(window, cx);
            StandaloneHarness {
                first,
                second: cx.focus_handle(),
                third: cx.focus_handle(),
            }
        });
        let (first, second, third) = view.read_with(cx, |this, _| {
            (this.first.clone(), this.second.clone(), this.third.clone())
        });
        settle(cx);

        for key in ["right", "left", "down", "up", "home", "end"] {
            cx.simulate_keystrokes(key);
            settle(cx);
            cx.update(|window, _| assert!(first.is_focused(window), "{key} moves nothing"));
        }
        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(second.is_focused(window));
            window.focus_next(cx);
            assert!(!third.is_focused(window), "its own tab_stop still applies");
            assert!(first.is_focused(window));
        });
    }
}
