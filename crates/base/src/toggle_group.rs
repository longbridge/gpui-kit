use std::{cell::RefCell, mem};

use gpui::{
    A11ySubtreeBuilder, AnyElement, App, Axis, Bounds, Div, Element, ElementId, FocusHandle,
    GlobalElementId, InspectorElementId, InteractiveElement, Interactivity, IntoElement,
    KeyDownEvent, LayoutId, ParentElement, Pixels, RenderOnce, Role, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, accesskit, div,
};

use crate::{StyledExt as _, roving_focus::Step};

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
/// Inside a group, the group decides which toggle is the stop, and `tab_index`
/// set on a toggle does not apply. A toggle with `tab_stop(false)` is never the
/// stop, so a group of only such toggles stays out of the tab order.
///
/// Inside a [`Toolbar`](crate::Toolbar) the toolbar owns the arrow keys, so the
/// group steps aside and each toggle is an item of the toolbar like any other.
#[derive(IntoElement)]
pub struct ToggleGroup {
    base: Stateful<Div>,
    style: StyleRefinement,
    axis: Axis,
}

impl ToggleGroup {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div().id(id.into()),
            style: StyleRefinement::default(),
            axis: Axis::Horizontal,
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

/// A toggle in its group.
pub(crate) struct ToggleEntry {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) pressed: bool,
    pub(crate) disabled: bool,
    /// The toggle's own setting, `false` to never be the group's stop.
    pub(crate) tab_stop: bool,
}

/// The toggles of a group in tree order.
type ToggleEntries = Vec<ToggleEntry>;

/// What surrounds the elements that lay out or prepaint right now.
///
/// A group holds its children as erased elements, and each toggle renders lazily
/// while the group lays out. So the toggles find their group here, also the ones
/// that are nested in wrappers.
enum Scope {
    /// A group that lays out, and the toggles it has so far.
    Layout(ToggleEntries),
    /// A group that prepaints, and which of its toggles is the tab stop.
    Prepaint(ToggleEntries, Option<usize>),
    /// A toolbar. Its arrow keys walk the tab stops inside of it, so a group has
    /// to leave every toggle a stop and the keys alone.
    Toolbar,
}

thread_local! {
    static SCOPES: RefCell<Vec<Scope>> = const { RefCell::new(Vec::new()) };
    /// Emptied lists for the next groups, which then allocate nothing.
    static SPARE_ENTRIES: RefCell<Vec<ToggleEntries>> = const { RefCell::new(Vec::new()) };
}

/// Run `f` inside of `scope`, and return the scope as `f` left it.
fn enter<R>(scope: Scope, f: impl FnOnce() -> R) -> (Scope, R) {
    SCOPES.with_borrow_mut(|scopes| scopes.push(scope));
    let result = f();
    let scope = SCOPES.with_borrow_mut(|scopes| scopes.pop());
    (scope.expect("scopes are left in order"), result)
}

/// Whether a toggle that renders now is in a group that moves focus itself.
pub(crate) fn is_in_group() -> bool {
    SCOPES.with_borrow(|scopes| matches!(scopes.last(), Some(Scope::Layout(_))))
}

/// The part an element has in the focus of a toggle group.
pub(crate) trait TogglePart: 'static {
    fn request_layout<R>(&mut self, request_layout: impl FnOnce() -> R) -> R {
        request_layout()
    }

    fn prepaint<E: InteractiveElement, R>(
        &mut self,
        root: &mut E,
        window: &mut Window,
        prepaint: impl FnOnce(&mut E, &mut Window) -> R,
    ) -> R;

    fn paint(&self, _: Bounds<Pixels>, _: &mut Window) {}

    fn write_a11y_info(&self, _: &mut accesskit::Node) {}
}

/// A group, or one that steps aside when `axis` is `None`.
struct GroupPart {
    axis: Option<Axis>,
    entries: ToggleEntries,
}

impl TogglePart for GroupPart {
    fn request_layout<R>(&mut self, request_layout: impl FnOnce() -> R) -> R {
        if self.axis.is_none() {
            return request_layout();
        }
        let entries = SPARE_ENTRIES.with_borrow_mut(|spare| spare.pop());
        let (scope, result) = enter(Scope::Layout(entries.unwrap_or_default()), request_layout);
        if let Scope::Layout(entries) = scope {
            self.entries = entries;
        }
        result
    }

    fn prepaint<E: InteractiveElement, R>(
        &mut self,
        root: &mut E,
        window: &mut Window,
        prepaint: impl FnOnce(&mut E, &mut Window) -> R,
    ) -> R {
        let Some(axis) = self.axis else {
            return prepaint(root, window);
        };
        let entries = mem::take(&mut self.entries);
        let focused = entries
            .iter()
            .position(|entry| entry.focus_handle.is_focused(window));
        let stop = tab_stop(&entries, focused);
        let (scope, result) = enter(Scope::Prepaint(entries, stop), || prepaint(root, window));

        // Focus that moves draws the window again before the next key, so only
        // a group that has it needs to listen.
        if let Scope::Prepaint(mut entries, _) = scope {
            if focused.is_some() {
                root.interactivity().on_key_down(move |event, window, cx| {
                    handle_key_down(axis, &entries, event, window, cx);
                });
            } else {
                entries.clear();
                SPARE_ENTRIES.with_borrow_mut(|spare| spare.push(entries));
            }
        }
        result
    }
}

/// The toggle that is the group's single tab stop: the focused one while the
/// group has focus, otherwise the first pressed one, otherwise the first.
fn tab_stop(entries: &[ToggleEntry], focused: Option<usize>) -> Option<usize> {
    let can_be_stop = |entry: &ToggleEntry| entry.tab_stop && !entry.disabled;
    focused
        .filter(|&ix| can_be_stop(&entries[ix]))
        .or_else(|| {
            let pressed = |entry: &ToggleEntry| entry.pressed && can_be_stop(entry);
            entries.iter().position(pressed)
        })
        .or_else(|| entries.iter().position(can_be_stop))
}

fn handle_key_down(
    axis: Axis,
    entries: &[ToggleEntry],
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    if window.default_prevented() {
        return;
    }
    let Some(step) = Step::from_keystroke(axis, &event.keystroke, cx) else {
        return;
    };
    let Some(target) = entries
        .iter()
        .position(|entry| entry.focus_handle.is_focused(window))
        .and_then(|current| step.target(current, entries.len(), |ix| !entries[ix].disabled))
    else {
        return;
    };

    cx.stop_propagation();
    window.prevent_default();
    window.focus(&entries[target].focus_handle, cx);
}

/// A toolbar, whose arrow keys also walk the toggles of a group inside of it.
pub(crate) struct ToolbarPart;

impl TogglePart for ToolbarPart {
    fn request_layout<R>(&mut self, request_layout: impl FnOnce() -> R) -> R {
        enter(Scope::Toolbar, request_layout).1
    }

    fn prepaint<E: InteractiveElement, R>(
        &mut self,
        root: &mut E,
        window: &mut Window,
        prepaint: impl FnOnce(&mut E, &mut Window) -> R,
    ) -> R {
        // A cached view or a virtual list lays out its content only now, and a
        // group in there has to step aside too.
        enter(Scope::Toolbar, || prepaint(root, window)).1
    }
}

/// A toggle, which also marks its accessibility node disabled, as
/// [`crate::A11yDisabledExt`] does for other controls.
pub(crate) struct ItemPart {
    disabled: bool,
    /// The toggle's place in its group.
    ix: Option<usize>,
}

impl ItemPart {
    /// A toggle that joins the group around it with `entry`, if any.
    pub(crate) fn new(disabled: bool, entry: Option<ToggleEntry>) -> Self {
        let ix = entry.and_then(|entry| {
            SCOPES.with_borrow_mut(|scopes| match scopes.last_mut() {
                Some(Scope::Layout(entries)) => {
                    entries.push(entry);
                    Some(entries.len() - 1)
                }
                _ => None,
            })
        });
        Self { disabled, ix }
    }
}

impl TogglePart for ItemPart {
    fn prepaint<E: InteractiveElement, R>(
        &mut self,
        root: &mut E,
        window: &mut Window,
        prepaint: impl FnOnce(&mut E, &mut Window) -> R,
    ) -> R {
        // The group chose its stop after this toggle rendered.
        if let Some(ix) = self.ix {
            SCOPES.with_borrow(|scopes| {
                let Some(Scope::Prepaint(entries, stop)) = scopes.last() else {
                    return;
                };
                let is_stop = *stop == Some(ix);
                let focus_handle = &entries[ix].focus_handle;
                if focus_handle.tab_stop != is_stop {
                    let focus_handle = focus_handle.clone().tab_stop(is_stop);
                    Root(root.interactivity()).track_focus(&focus_handle);
                }
            });
        }
        prepaint(root, window)
    }

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        crate::reveal_tab_focus::control(bounds, window);
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        if self.disabled {
            node.set_disabled();
        }
    }
}

/// An element that is already built, to call its builder methods on.
struct Root<'a>(&'a mut Interactivity);

impl InteractiveElement for Root<'_> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0
    }
}

/// The root of a group, a toolbar or a toggle with its [`TogglePart`]. It is no
/// element of its own: everything else is the root's.
pub(crate) struct ToggleElement<P, E> {
    part: P,
    root: E,
}

impl<P: TogglePart, E: Element + InteractiveElement> ToggleElement<P, E> {
    pub(crate) fn new(part: P, root: E) -> Self {
        Self { part, root }
    }
}

impl<P: TogglePart, E: InteractiveElement> InteractiveElement for ToggleElement<P, E> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.root.interactivity()
    }
}

impl<P: TogglePart, E: Element + InteractiveElement> Element for ToggleElement<P, E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.root)
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.root.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let root = &mut self.root;
        self.part
            .request_layout(|| root.request_layout(id, inspector_id, window, cx))
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.part.prepaint(&mut self.root, window, |root, window| {
            root.prepaint(id, inspector_id, bounds, request_layout, window, cx)
        })
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.part.paint(bounds, window);
        self.root.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }

    fn a11y_role(&self) -> Option<Role> {
        self.root.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.root.write_a11y_info(node);
        self.part.write_a11y_info(node);
    }

    fn a11y_synthetic_children(
        &mut self,
        prepaint: &mut Self::PrepaintState,
        builder: &mut A11ySubtreeBuilder,
    ) {
        self.root.a11y_synthetic_children(prepaint, builder);
    }
}

impl Styled for ToggleGroup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for ToggleGroup {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements);
    }
}

impl InteractiveElement for ToggleGroup {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for ToggleGroup {}

impl RenderOnce for ToggleGroup {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let axis = self.axis;
        let in_toolbar = SCOPES.with_borrow(|scopes| matches!(scopes.last(), Some(Scope::Toolbar)));

        ToggleElement::new(
            GroupPart {
                axis: (!in_toolbar).then_some(axis),
                entries: Vec::new(),
            },
            self.base
                .role(Role::Toolbar)
                .aria_orientation(match axis {
                    Axis::Horizontal => accesskit::Orientation::Horizontal,
                    Axis::Vertical => accesskit::Orientation::Vertical,
                })
                .refine_style(&self.style),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Toggle, Toolbar};
    use gpui::{AnyView, AppContext as _, Context, Entity, Render};
    use gpui::{TestAppContext, VisualTestContext, px};
    use std::rc::Rc;

    type Changes = Rc<RefCell<Vec<(usize, bool)>>>;

    /// Four toggles between two plain focus stops.
    struct Harness {
        axis: Axis,
        pressed: Vec<usize>,
        disabled: Vec<usize>,
        opted_out: Vec<usize>,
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
                    .tab_stop(!self.opted_out.contains(&ix))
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
        fixture_with_opted_out(cx, axis, pressed, disabled, &[])
    }

    /// The same, with `tab_stop(false)` on the `opted_out` toggles.
    fn fixture_with_opted_out<'a>(
        cx: &'a mut TestAppContext,
        axis: Axis,
        pressed: &[usize],
        disabled: &[usize],
        opted_out: &[usize],
    ) -> Fixture<'a> {
        let changes = Changes::default();
        let (view, cx) = cx.add_window_view({
            let changes = changes.clone();
            let (pressed, disabled) = (pressed.to_vec(), disabled.to_vec());
            let opted_out = opted_out.to_vec();
            move |window, cx| {
                let before = cx.focus_handle().tab_stop(true);
                before.focus(window, cx);
                Harness {
                    axis,
                    pressed,
                    disabled,
                    opted_out,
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
    fn a_toggle_that_opts_out_is_never_the_stop(cx: &mut TestAppContext) {
        let mut f = fixture_with_opted_out(cx, Axis::Horizontal, &[0], &[], &[0, 1]);
        f.tab();
        assert_eq!(f.focused(), Some(2), "the pressed toggle opted out");
        // The arrow keys still reach it, and the stop stays where it was.
        assert_eq!(f.focus_after("left"), Some(1));
        f.tab();
        assert_eq!(f.focused(), Some(2));
        f.tab();
        f.cx.update(|window, _| assert!(f.after.is_focused(window)));
    }

    #[gpui::test]
    fn a_group_of_toggles_that_opt_out_is_no_tab_stop(cx: &mut TestAppContext) {
        let mut f = fixture_with_opted_out(cx, Axis::Horizontal, &[1], &[], &[0, 1, 2, 3]);
        f.tab();
        f.cx.update(|window, _| assert!(f.after.is_focused(window)));
        f.shift_tab();
        f.cx.update(|window, _| assert!(f.before.is_focused(window)));

        // Focus that gets in another way does not make it one.
        f.focus(1);
        f.tab();
        f.cx.update(|window, _| assert!(f.after.is_focused(window)));
        f.shift_tab();
        f.cx.update(|window, _| assert!(f.before.is_focused(window)));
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

    /// A toggle group in a view of its own.
    struct GroupView {
        toggles: [FocusHandle; 3],
    }

    impl Render for GroupView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ToggleGroup::new("group").children(self.toggles.iter().enumerate().map(
                |(ix, handle)| {
                    Toggle::new(("toggle", ix))
                        .size(px(20.))
                        .track_focus(handle)
                },
            ))
        }
    }

    /// The toolbar holds that view cached, so the group lays out only when the
    /// toolbar is prepainted.
    struct CachedToolbarHarness {
        leading: FocusHandle,
        group: Entity<GroupView>,
        trailing: FocusHandle,
    }

    impl Render for CachedToolbarHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Toolbar::new("toolbar")
                .child(div().id("leading").size(px(10.)).track_focus(&self.leading))
                .child(
                    AnyView::from(self.group.clone())
                        .cached(StyleRefinement::default().w(px(60.)).h(px(20.))),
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
    fn a_toolbar_moves_through_a_group_in_a_cached_view(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let leading = cx.focus_handle().tab_stop(true);
            leading.focus(window, cx);
            CachedToolbarHarness {
                leading,
                group: cx.new(|cx| GroupView {
                    toggles: [(); 3].map(|_| cx.focus_handle()),
                }),
                trailing: cx.focus_handle().tab_stop(true),
            }
        });
        let stops = view.read_with(cx, |this, cx| {
            let [first, second, third] = this.group.read(cx).toggles.clone();
            [
                this.leading.clone(),
                first,
                second,
                third,
                this.trailing.clone(),
            ]
        });
        settle(cx);

        for (key, order) in [("right", [1, 2, 3, 4, 0, 1]), ("left", [0, 4, 3, 2, 1, 0])] {
            for expected in order {
                cx.simulate_keystrokes(key);
                settle(cx);
                cx.update(|window, _| {
                    let focused = stops.iter().position(|stop| stop.is_focused(window));
                    assert_eq!(focused, Some(expected), "{key}");
                });
            }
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
