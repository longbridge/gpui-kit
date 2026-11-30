//! A pane that hides extra nodes along its four sides and slides them in
//! when the pointer approaches the edge — a GPUI Kit port of ControlsFX's
//! `HiddenSidesPane` (BSD-3-Clause, behavior reference only).
//!
//! One full-size [`content`] sits under up to four hidden side nodes. With
//! the pointer within [`HiddenSidesPane::trigger_distance`] of an edge the
//! matching side slides in over the content without pushing it; leaving the
//! pane hides it again. A side can be pinned open by the caller, and while
//! it is pinned the mouse rules do not apply at all.
//!
//! ```text
//! HiddenSidesPane::new("tools")
//!     .content(v_flex().child("Editor"))
//!     .top(h_flex().child("Toolbar"))
//!     .left(h_flex().child("Outline"))
//!     .side_size(PaneSide::Left, rems(8.))
//!     .trigger_distance(px(16.))
//! ```
//!
//! The animation slides the node over `side_size × visibility` of its
//! travel with the theme's enter/exit curves; interruption resumes from the
//! value sampled at that instant, the way the canonical motion rule
//! requires.
//!
//! [`content`]: HiddenSidesPane::content

use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    AbsoluteLength, App, Bounds, DefiniteLength, ElementId, Entity, InteractiveElement,
    IntoElement, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    RenderOnce, Styled, Window, canvas, prelude::FluentBuilder as _, px, rems,
};
use gpui_base::{Easing, SignedDuration, Transition, transition};

use crate::{ActiveTheme, ElementExt as _, StyledExt as _};

/// One of the four physical edges of a [`HiddenSidesPane`].
///
/// Physical, not logical: a `Left` side sits on the left edge in every
/// layout direction, matching the ControlsFX reference. `Placement` is not
/// reused because its RTL mapping belongs to the sheet, not to panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneSide {
    /// The top edge.
    Top,
    /// The right edge.
    Right,
    /// The bottom edge.
    Bottom,
    /// The left edge.
    Left,
}

impl PaneSide {
    /// All sides in the ControlsFX constructor order.
    pub(crate) const ALL: [PaneSide; 4] = [
        PaneSide::Top,
        PaneSide::Right,
        PaneSide::Bottom,
        PaneSide::Left,
    ];

    /// The index into side-indexed storage, in [`Self::ALL`] order.
    pub(crate) fn ix(self) -> usize {
        match self {
            PaneSide::Top => 0,
            PaneSide::Right => 1,
            PaneSide::Bottom => 2,
            PaneSide::Left => 3,
        }
    }
}

/// A pane with up to four hidden side nodes that slide over its content.
///
/// All fields are private; construct with [`HiddenSidesPane::new`] and the
/// builder methods.
#[derive(IntoElement)]
#[non_exhaustive]
pub struct HiddenSidesPane {
    id: ElementId,
    style: gpui::StyleRefinement,
    content: Option<gpui::AnyElement>,
    sides: [Option<gpui::AnyElement>; 4],
    side_sizes: [DefiniteLength; 4],
    trigger_distance: Pixels,
    pinned_side: Option<PaneSide>,
    on_pinned_change: Option<Rc<dyn Fn(&Option<PaneSide>, &mut Window, &mut App) + 'static>>,
    animation_delay: Duration,
    animation_duration: Duration,
    easing_enter: Option<Easing>,
    easing_exit: Option<Easing>,
}

impl HiddenSidesPane {
    /// Create an empty pane: no content, no side nodes, a 16 px mouse
    /// trigger, a 300 ms animation delay on show and hide, a 200 ms
    /// animation (the ControlsFX reference values) and `rems(6)` side
    /// widths.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: gpui::StyleRefinement::default(),
            content: None,
            sides: [None, None, None, None],
            side_sizes: std::array::from_fn(|_| rems(6.).into()),
            trigger_distance: px(16.),
            pinned_side: None,
            on_pinned_change: None,
            animation_delay: Duration::from_millis(300),
            animation_duration: Duration::from_millis(200),
            easing_enter: None,
            easing_exit: None,
        }
    }

    /// Set the full-size content the side nodes slide over.
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    /// Set the node that hides along the top edge.
    pub fn top(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Top.ix()] = Some(node.into_any_element());
        self
    }

    /// Set the node that hides along the right edge.
    pub fn right(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Right.ix()] = Some(node.into_any_element());
        self
    }

    /// Set the node that hides along the bottom edge.
    pub fn bottom(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Bottom.ix()] = Some(node.into_any_element());
        self
    }

    /// Set the node that hides along the left edge.
    pub fn left(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Left.ix()] = Some(node.into_any_element());
        self
    }

    /// How close to an edge the pointer must come for that side to slide
    /// in. `0` or less turns every mouse rule off: sides only show when
    /// pinned. Default: `16px`.
    pub fn trigger_distance(mut self, distance: Pixels) -> Self {
        self.trigger_distance = distance;
        self
    }

    /// Pin a side open, decided by the caller. While a side is pinned the
    /// mouse rules never fire; the pin slides the side in at once, without
    /// the animation delay. Pair with [`Self::on_pinned_change`] to react to
    /// the caller's own change. Default: `None`.
    pub fn pinned_side(mut self, side: Option<PaneSide>) -> Self {
        self.pinned_side = side;
        self
    }

    /// Observe the pinned side as the pane settles it.
    pub fn on_pinned_change<F>(mut self, on_pinned_change: F) -> Self
    where
        F: Fn(&Option<PaneSide>, &mut Window, &mut App) + 'static,
    {
        self.on_pinned_change = Some(Rc::new(on_pinned_change));
        self
    }

    /// How long the pointer must hold the trigger before a slide starts.
    /// The same delay applies to show and to hide, like the reference;
    /// pinned changes ignore it. Default: `300ms`.
    pub fn animation_delay(mut self, delay: Duration) -> Self {
        self.animation_delay = delay;
        self
    }

    /// How long one slide takes. Default: `200ms`, the ControlsFX
    /// reference duration; the theme's `duration_slow` token stays reachable
    /// through this same builder.
    pub fn animation_duration(mut self, duration: Duration) -> Self {
        self.animation_duration = duration;
        self
    }

    /// The easing curve of the slide-in. Default: the theme's
    /// `easing_enter` motion token.
    pub fn easing_enter(mut self, easing: Easing) -> Self {
        self.easing_enter = Some(easing);
        self
    }

    /// The easing curve of the slide-out. Default: the theme's
    /// `easing_exit` motion token.
    pub fn easing_exit(mut self, easing: Easing) -> Self {
        self.easing_exit = Some(easing);
        self
    }

    /// How far out the given side's node sits when hidden. The node slides
    /// over exactly `side_size × visibility` of this travel. Default:
    /// `rems(6)`.
    pub fn side_size(mut self, side: PaneSide, size: impl Into<DefiniteLength>) -> Self {
        self.side_sizes[side.ix()] = size.into();
        self
    }
}

impl Styled for HiddenSidesPane {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

/// The pane's interaction state, kept across renders in keyed state: which
/// side the mouse wants open, whether the button is held down, and the
/// pinned side seen last so the caller's change can be reported.
#[derive(Clone, Default)]
struct PaneRuntime {
    /// The side the mouse wants open, `None` when no trigger zone matches.
    shown: Option<PaneSide>,
    /// The side the previous wish pointed at, so a hide can play its slide
    /// while every other side closes at once (research (a).7).
    last_shown: Option<PaneSide>,
    /// The side whose pin just went away, so its own close keeps the full
    /// delayed slide (the reference replays the timeline on unpin).
    just_unpinned: Option<PaneSide>,
    /// The mouse button is held over the pane: auto-hide waits, the
    /// reference's MOUSE_PRESSED guard (research (a).5).
    mouse_down: bool,
    /// The pinned side reported last, so a caller change fires exactly once.
    prev_pinned: Option<PaneSide>,
    /// The laid-out bounds of each side node, recorded on the node's own
    /// prepaint; the hide decision reads them like the reference's
    /// `isMouseMovedOutsideSides` (research (a).3).
    side_bounds: [Bounds<Pixels>; 4],
}

/// Set the wished side, remembering the previous one for the hide slide.
/// `false` means the wish was already this side — the reference's RUNNING
/// guard, the running slide is never restarted (research (a).7).
fn set_shown(runtime: &mut PaneRuntime, side: Option<PaneSide>) -> bool {
    if runtime.shown == side {
        return false;
    }
    runtime.last_shown = runtime.shown;
    runtime.shown = side;
    true
}

/// The allocation-free transition channel name of a side.
fn channel_of(side: PaneSide) -> &'static str {
    match side {
        PaneSide::Top => "vis-top",
        PaneSide::Right => "vis-right",
        PaneSide::Bottom => "vis-bottom",
        PaneSide::Left => "vis-left",
    }
}

/// The pointer flow is window-level (root.rs:742 pattern): in real windows
/// the element-level handlers turned out to depend on element hitboxes and
/// never fired, so the pane registers window listeners from a paint hook
/// every frame instead. Pin rules are unchanged: a pinned pane skips every
/// pointer rule (K-3), and a zero trigger leaves the pane fully
/// pointer-deaf (K-4). Debug lines print only on state changes.
fn register_pointer_flow(
    window: &mut Window,
    runtime: &Entity<Rc<RefCell<PaneRuntime>>>,
    bounds_rc: &Rc<RefCell<Bounds<Pixels>>>,
    trigger: Pixels,
    pinned_side: Option<PaneSide>,
    hs_debug: bool,
) {
    window.on_mouse_event::<MouseMoveEvent>({
        let bounds_rc = bounds_rc.clone();
        let runtime = runtime.clone();
        move |event, phase, _, cx| {
            if !phase.bubble() || pinned_side.is_some() || trigger <= px(0.) {
                return;
            }
            let bounds = *bounds_rc.borrow();
            let side = side_at(&bounds, event.position, trigger);
            runtime.update(cx, |runtime, cx| {
                let mut runtime = runtime.borrow_mut();
                // While the button is held the pane never hides (K-5);
                // moving within the open side keeps it.
                if runtime.mouse_down {
                    return;
                }
                let mut suppressed = false;
                let next = match side {
                    Some(side) => Some(side),
                    // A pointer over the open node's own body starts no
                    // hide: the reference checks the laid-out side bounds
                    // before hiding (research (a).3).
                    None => {
                        let on_open_node = runtime.shown.is_some_and(|shown| {
                            runtime.side_bounds[shown.ix()].contains(&event.position)
                        });
                        suppressed = on_open_node;
                        if on_open_node {
                            runtime.shown
                        } else {
                            None
                        }
                    }
                };
                let changed = set_shown(&mut runtime, next);
                if changed && hs_debug {
                    eprintln!(
                        "[HS_DEBUG] pos={:?} side_at={side:?} suppressed={suppressed} side_bounds={:?} pinned={pinned_side:?} trigger={trigger:?}",
                        event.position,
                        runtime.side_bounds,
                    );
                    if next.is_none() {
                        let old = runtime.last_shown;
                        eprintln!("[HS_DEBUG] HIDE-START side={old:?} at={:?}", event.position);
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        }
    });
    window.on_mouse_event::<MouseDownEvent>({
        let bounds_rc = bounds_rc.clone();
        let runtime = runtime.clone();
        move |event, phase, _, cx| {
            if !phase.bubble() || pinned_side.is_some() {
                return;
            }
            let bounds = *bounds_rc.borrow();
            if !bounds.contains(&event.position) {
                return;
            }
            runtime.update(cx, |runtime, cx| {
                let mut runtime = runtime.borrow_mut();
                if !runtime.mouse_down {
                    runtime.mouse_down = true;
                    if hs_debug {
                        eprintln!("[HS_DEBUG] PRESSED at={:?}", event.position);
                    }
                    cx.notify();
                }
            });
        }
    });
    window.on_mouse_event::<MouseUpEvent>({
        let bounds_rc = bounds_rc.clone();
        let runtime = runtime.clone();
        move |event, phase, _, cx| {
            if !phase.bubble() || pinned_side.is_some() {
                return;
            }
            let bounds = *bounds_rc.borrow();
            let side = side_at(&bounds, event.position, trigger);
            runtime.update(cx, |runtime, cx| {
                let mut runtime = runtime.borrow_mut();
                runtime.mouse_down = false;
                // Re-evaluate the side on release, wherever it happened
                // (K-5; the reference's MOUSE_RELEASED filter).
                if set_shown(&mut runtime, side) {
                    if hs_debug {
                        eprintln!(
                            "[HS_DEBUG] RELEASED side_at={side:?} at={:?}",
                            event.position
                        );
                    }
                    cx.notify();
                }
            });
        }
    });
}

/// Which side the pointer is in, if any: the reference's `getSide` region
/// test, verbatim (research (a).4) — the fixed L→R→T→B priority, one side
/// wins. `trigger <= 0` returns `None` always, turning every mouse rule
/// off (K-4).
fn side_at(
    pane_bounds: &Bounds<Pixels>,
    position: Point<Pixels>,
    trigger: Pixels,
) -> Option<PaneSide> {
    if trigger <= px(0.) || !pane_bounds.contains(&position) {
        return None;
    }
    let local = position - pane_bounds.origin;

    if local.x <= trigger {
        return Some(PaneSide::Left);
    }
    if local.x > pane_bounds.size.width - trigger {
        return Some(PaneSide::Right);
    }
    if local.y <= trigger {
        return Some(PaneSide::Top);
    }
    if local.y > pane_bounds.size.height - trigger {
        return Some(PaneSide::Bottom);
    }
    None
}

impl RenderOnce for HiddenSidesPane {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The slide: one motion value per side, sampled while the pane
        // renders. `transition` resumes from the value sampled at the
        // instant of a retarget — the single deviation the spec records
        // against ControlsFX's restart (gpui_base::motion).
        let theme = cx.theme();
        let motion = theme.motion_tokens();
        let easing_enter = self
            .easing_enter
            .clone()
            .unwrap_or_else(|| motion.easing_enter.clone());
        let easing_exit = self
            .easing_exit
            .clone()
            .unwrap_or_else(|| motion.easing_exit.clone());

        // TEMPORARY DIAGNOSTICS (HS_DEBUG): removed after the real-pointer
        // auto-hide investigation. Not for the commit.
        let hs_debug = std::env::var("HS_DEBUG").is_ok();

        // Interaction state plus the pane's own bounds, which only the
        // element knows once it lays out (the dock's bounds-record pattern,
        // `tab_bar.rs:737-741`).
        let runtime = window.use_keyed_state(
            ElementId::NamedChild(Arc::new(self.id.clone()), "runtime".into()),
            cx,
            |_, _| Rc::new(RefCell::new(PaneRuntime::default())),
        );
        let pane_bounds = window.use_keyed_state(
            ElementId::NamedChild(Arc::new(self.id.clone()), "bounds".into()),
            cx,
            |_, _| Rc::new(RefCell::new(Bounds::default())),
        );
        let bounds_rc = pane_bounds.read(cx).clone();

        // Report a caller-side pin change exactly once, then settle the
        // shown side at once: a pin slides in with no delay.
        let prev_pinned = runtime.read(cx).borrow().prev_pinned;
        let pinned_changed = prev_pinned != self.pinned_side;
        if pinned_changed {
            runtime.update(cx, |runtime, _| {
                let mut runtime = runtime.borrow_mut();
                runtime.prev_pinned = self.pinned_side;
                // Unpinning keeps the pinned side's own delayed close; only
                // a pin that just went away gets this treatment.
                runtime.just_unpinned = prev_pinned.filter(|_| self.pinned_side.is_none());
            });
        }
        let just_unpinned = runtime.read(cx).borrow().just_unpinned;

        // The pinned side wins over the mouse's wish; with no pin the mouse
        // decides which side (if any) is open.
        let shown = self.pinned_side.or_else(|| runtime.read(cx).borrow().shown);
        let last_shown = runtime.read(cx).borrow().last_shown;

        let content = self.content;

        // Side nodes slide over `side_size × visibility` of their travel,
        // one motion value per side.
        let mut taken: [Option<gpui::AnyElement>; 4] =
            std::array::from_fn(|ix| self.sides[ix].take());
        let mut side_elements = Vec::new();
        for side in PaneSide::ALL {
            let Some(node) = taken[side.ix()].take() else {
                continue;
            };
            let target = if shown == Some(side) { 1.0 } else { 0.0 };
            let easing = if target == 1.0 {
                easing_enter.clone()
            } else {
                easing_exit.clone()
            };
            // A pinned side plays with no delay; the hide of the side the
            // mouse last wanted — or a side just unpinned, the reference
            // replays the same timeline there — plays the full delayed
            // flip; a side closed because another opened goes at once — the
            // reference pulls the others to 0 inside `show`, no slide for a
            // side the user did not ask about (research (a).7).
            let mut policy = if self.pinned_side == Some(side) {
                Transition::new(self.animation_duration)
            } else {
                Transition::new(self.animation_duration)
                    .delay(SignedDuration::from(self.animation_delay))
            };
            if target == 0.0
                && last_shown != Some(side)
                && just_unpinned != Some(side)
                && self.pinned_side != Some(side)
            {
                policy = Transition::new(Duration::ZERO);
            }
            let policy = policy.easing(easing);
            let vis = transition(
                (self.id.clone(), channel_of(side)),
                target,
                policy,
                window,
                cx,
            );
            if vis <= 0.0 {
                // The reference's `setVisible(visibility > 0)`: a hidden
                // node is not laid out at all (research (a).10).
                continue;
            }
            let bounds = *bounds_rc.borrow();
            // A fraction side size resolves against the pane's own edge
            // length; absolute sizes (px, rems) ignore the base.
            let base = match side {
                PaneSide::Top | PaneSide::Bottom => bounds.size.width,
                PaneSide::Left | PaneSide::Right => bounds.size.height,
            };
            let size_px =
                self.side_sizes[side.ix()].to_pixels(AbsoluteLength::from(base), window.rem_size());
            let travel = size_px - size_px * vis;
            let placed = match side {
                PaneSide::Top => gpui::div()
                    .absolute()
                    .top(-travel)
                    .left_0()
                    .right_0()
                    .h(size_px),
                PaneSide::Bottom => gpui::div()
                    .absolute()
                    .bottom(-travel)
                    .left_0()
                    .right_0()
                    .h(size_px),
                PaneSide::Left => gpui::div()
                    .absolute()
                    .left(-travel)
                    .top_0()
                    .bottom_0()
                    .w(size_px),
                PaneSide::Right => gpui::div()
                    .absolute()
                    .right(-travel)
                    .top_0()
                    .bottom_0()
                    .w(size_px),
            }
            .debug_selector(move || format!("hidden-side-{side:?}"))
            // Record the laid-out node bounds: the mouse rules ask whether
            // the pointer is on the open node itself (research (a).3).
            .on_prepaint({
                let runtime = runtime.clone();
                move |bounds, _, cx| {
                    runtime.update(cx, |runtime, _| {
                        let mut runtime = runtime.borrow_mut();
                        // Throttled: only a changed layout prints.
                        let changed = runtime.side_bounds[side.ix()] != bounds;
                        runtime.side_bounds[side.ix()] = bounds;
                        if hs_debug && changed {
                            eprintln!("[HS_DEBUG] BOUNDS-REGISTER side={side:?} bounds={bounds:?}");
                        }
                    });
                }
            });
            side_elements.push(placed.child(node).into_any_element());
        }

        let root = gpui::div()
            .id(self.id.clone())
            .debug_selector(|| "hidden-sides-pane-root".into())
            .relative()
            .overflow_hidden()
            .flex()
            .flex_1()
            .min_w_0()
            .refine_style(&self.style)
            .on_prepaint({
                let bounds_rc = bounds_rc.clone();
                move |bounds, _, _| *bounds_rc.borrow_mut() = bounds
            })
            .child(canvas(|_, _, _| {}, {
                let runtime = runtime.clone();
                let trigger = self.trigger_distance;
                let pinned_side = self.pinned_side;
                move |_, _, window, _| {
                    // Register at paint phase (root.rs:742): window
                    // listeners are cleared every frame.
                    register_pointer_flow(
                        window,
                        &runtime,
                        &bounds_rc,
                        trigger,
                        pinned_side,
                        hs_debug,
                    );
                }
            }))
            .when_some(content, |root, content| root.child(content))
            .when(pinned_changed, |root| {
                if let Some(on_pinned_change) = self.on_pinned_change.clone() {
                    let pinned = self.pinned_side;
                    on_pinned_change(&pinned, window, cx);
                }
                root
            });

        // The pane clips its own bounds: side nodes travel outside them but
        // never paint outside them (research (a).9).
        root.children(side_elements)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, InteractiveElement, Modifiers, MouseButton, Render, TestAppContext, div, point,
        px, rems, size,
    };
    use std::cell::Cell;

    /// The builder defaults, the clamps and the side sizing read back (the
    /// mandated builder-pattern test).
    #[test]
    fn test_hidden_sides_pane_builder() {
        let pane = HiddenSidesPane::new("pane")
            .content(gpui::div())
            .top(gpui::div())
            .right(gpui::div())
            .bottom(gpui::div())
            .left(gpui::div())
            .trigger_distance(px(24.))
            .pinned_side(Some(PaneSide::Left))
            .animation_delay(Duration::from_millis(150))
            .animation_duration(Duration::from_millis(280))
            .side_size(PaneSide::Left, rems(8.));

        assert_eq!(pane.trigger_distance, px(24.));
        assert_eq!(pane.pinned_side, Some(PaneSide::Left));
        assert_eq!(pane.animation_delay, Duration::from_millis(150));
        assert_eq!(pane.animation_duration, Duration::from_millis(280));
        assert_eq!(
            pane.side_sizes[PaneSide::Left.ix()],
            DefiniteLength::from(rems(8.))
        );
        for side in PaneSide::ALL {
            assert!(
                pane.sides[side.ix()].is_some(),
                "every side builder registers its node"
            );
        }

        // Defaults.
        let plain = HiddenSidesPane::new("pane");
        assert_eq!(plain.trigger_distance, px(16.));
        assert_eq!(plain.pinned_side, None);
        assert_eq!(plain.animation_delay, Duration::from_millis(300));
        assert_eq!(plain.animation_duration, Duration::from_millis(200));
        assert_eq!(
            plain.side_sizes[PaneSide::Top.ix()],
            DefiniteLength::from(rems(6.))
        );
        assert!(plain.easing_enter.is_none());
        assert!(plain.easing_exit.is_none());

        // Side indices follow the ControlsFX constructor order.
        assert_eq!(
            PaneSide::ALL,
            [
                PaneSide::Top,
                PaneSide::Right,
                PaneSide::Bottom,
                PaneSide::Left
            ]
        );
    }

    /// The reference's `getSide` region test, verbatim: the fixed
    /// L→R→T→B priority, one side wins, and a non-positive trigger
    /// disables the mouse entirely (research (a).4, K-4).
    #[test]
    fn test_hidden_sides_side_at_priority() {
        let pane = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(100.)));
        let trigger = px(16.);

        // The left zone wins the whole strip even where zones overlap in a
        // corner: at (8, 8) both L and T match, L comes first.
        assert_eq!(
            side_at(&pane, point(px(8.), px(8.)), trigger),
            Some(PaneSide::Left)
        );
        assert_eq!(
            side_at(&pane, point(px(8.), px(50.)), trigger),
            Some(PaneSide::Left)
        );

        // Right beats top/bottom in the right corner strip.
        assert_eq!(
            side_at(&pane, point(px(192.), px(8.)), trigger),
            Some(PaneSide::Right)
        );
        assert_eq!(
            side_at(&pane, point(px(192.), px(92.)), trigger),
            Some(PaneSide::Right)
        );

        // Top inside, then bottom at the lower edge — the pane's bounds
        // are half-open (geometry.rs:contains), so the last inside pixel
        // row is just below the corner.
        assert_eq!(
            side_at(&pane, point(px(50.), px(8.)), trigger),
            Some(PaneSide::Top)
        );
        assert_eq!(
            side_at(&pane, point(px(50.), px(92.)), trigger),
            Some(PaneSide::Bottom)
        );
        assert_eq!(
            side_at(&pane, point(px(50.), px(99.)), trigger),
            Some(PaneSide::Bottom)
        );

        // The middle of the pane is no side at all.
        assert_eq!(side_at(&pane, point(px(50.), px(50.)), trigger), None);
        // Exactly on the right trigger bound: `x > width - trigger` is
        // strict, so the boundary pixel belongs to the middle.
        assert_eq!(side_at(&pane, point(px(184.), px(50.)), trigger), None);

        // Outside the pane is no side.
        assert_eq!(side_at(&pane, point(px(220.), px(50.)), trigger), None);

        // A zero (or negative) trigger disables the mouse rules entirely,
        // wherever the pointer sits (K-4).
        assert_eq!(side_at(&pane, point(px(8.), px(8.)), px(0.)), None);
        assert_eq!(side_at(&pane, point(px(8.), px(8.)), px(-1.)), None);
    }

    /// The three panes the mouse/pin behavior test drives: one with the
    /// default trigger, one with `trigger_distance(0)` and one with a
    /// caller-owned pin.
    struct HiddenSidesHarness {
        pin: bool,
        pin_events: Rc<Cell<usize>>,
    }

    impl Render for HiddenSidesHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pin = self.pin.then_some(PaneSide::Top);
            let pin_events = self.pin_events.clone();
            div()
                .flex()
                .flex_col()
                .gap_4()
                .p(px(4.))
                .w(px(320.))
                .child(
                    div().debug_selector(|| "hs-mouse-wrap".into()).child(
                        HiddenSidesPane::new("hs-mouse")
                            .w(px(200.))
                            .h(px(100.))
                            .content(div())
                            .left(div().w(rems(6.)).h_full().bg(gpui::black())),
                    ),
                )
                .child(
                    div().debug_selector(|| "hs-zero-wrap".into()).child(
                        HiddenSidesPane::new("hs-zero")
                            .w(px(200.))
                            .h(px(100.))
                            .trigger_distance(px(0.))
                            .content(div())
                            .right(div().w(px(40.)).h_full().bg(gpui::black())),
                    ),
                )
                .child(
                    div().debug_selector(|| "hs-pin-wrap".into()).child(
                        HiddenSidesPane::new("hs-pin")
                            .w(px(200.))
                            .h(px(100.))
                            .content(div())
                            .top(div().w_full().h(px(24.)).bg(gpui::black()))
                            .pinned_side(pin)
                            .on_pinned_change(move |_, _, _| {
                                pin_events.set(pin_events.get() + 1);
                            }),
                    ),
                )
        }
    }

    /// One combined behavior test: slide-in on the trigger edge, auto-hide
    /// in the middle, the held-button guard with a release re-evaluation, a
    /// zero trigger that disables the mouse, and a pin that ignores the
    /// mouse entirely (K-1, K-3, K-4, K-5, research (a).5).
    #[gpui::test]
    fn test_hidden_sides_mouse_rules_and_pin(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|_, _| HiddenSidesHarness {
            pin: false,
            pin_events: Rc::new(Cell::new(0)),
        });
        // First paint: the panes measure their bounds on prepaint.
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let wrap = cx.debug_bounds("hs-mouse-wrap").unwrap();
        let edge = point(wrap.origin.x + px(10.), wrap.origin.y + px(50.));
        let middle = point(wrap.origin.x + px(100.), wrap.origin.y + px(50.));
        // Delay + duration of one flip, on the test clock.
        let flip = Duration::from_millis(540);

        // K-1: approaching the left edge slides the left node in.
        cx.simulate_mouse_move(edge, None, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let node = cx
            .debug_bounds("hidden-side-Left")
            .expect("left node visible at the edge");
        assert!(node.size.width > px(0.));

        // a.3: moving over the open node's own body starts no hide; the
        // hide waits until the pointer leaves the node bounds.
        let body = point(wrap.origin.x + px(60.), wrap.origin.y + px(50.));
        cx.simulate_mouse_move(body, None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let kept = cx
            .debug_bounds("hidden-side-Left")
            .expect("the open node keeps the side while hovered");
        assert!(kept.size.width > px(0.));

        // a.3: moving to the middle hides it again.
        cx.simulate_mouse_move(middle, None, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Left").is_none(),
            "auto-hide at the middle"
        );

        // K-5: pressed down, the side survives a move away; on release the
        // side is re-evaluated and hides.
        cx.simulate_mouse_move(edge, None, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(middle, Some(MouseButton::Left), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let held = cx
            .debug_bounds("hidden-side-Left")
            .expect("the side stays while pressed");
        assert!(held.size.width > px(0.));
        cx.simulate_mouse_up(middle, MouseButton::Left, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Left").is_none(),
            "release re-evaluates the side"
        );

        // K-5, outside release: the pressed guard drops and the side hides
        // even when the button is let go off the pane, then the mouse rules
        // work again for a later hover.
        cx.simulate_mouse_move(edge, None, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(
            point(wrap.origin.x + px(280.), wrap.origin.y + px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Left").is_none(),
            "a release outside the pane drops the pressed guard"
        );
        cx.simulate_mouse_move(edge, None, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let again = cx
            .debug_bounds("hidden-side-Left")
            .expect("the mouse rules work after an outside release");
        assert!(again.size.width > px(0.));
        cx.simulate_mouse_move(middle, None, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // K-4: a zero trigger leaves the right node closed wherever the
        // pointer goes — only a pin could open it.
        let zero = cx.debug_bounds("hs-zero-wrap").unwrap();
        cx.simulate_mouse_move(
            point(zero.origin.x + px(8.), zero.origin.y + px(50.)),
            None,
            Modifiers::default(),
        );
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Right").is_none(),
            "trigger 0 turns the mouse rules off"
        );

        // K-3: the pin decides on its own. Unpinned hides the top node;
        // pinning shows it at once (no delay); the mouse cannot change it.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Top").is_none(),
            "unpinned top node stays hidden"
        );
        view.update(cx, |harness, cx| {
            harness.pin = true;
            cx.notify();
        });
        cx.executor().advance_clock(Duration::from_millis(220));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let top = cx
            .debug_bounds("hidden-side-Top")
            .expect("pinning shows the top node without the delay");
        assert!(top.size.height > px(0.));
        cx.simulate_mouse_move(middle, None, Modifiers::default());
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Top").is_some(),
            "a pinned side ignores the mouse rules"
        );

        // The reference replays the same timeline on unpin: the top node is
        // still laid out right after the flip and gone once the slide
        // played (research (a).7).
        view.update(cx, |harness, cx| {
            harness.pin = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let closing = cx
            .debug_bounds("hidden-side-Top")
            .expect("unpin plays the hide slide");
        assert!(closing.size.height > px(0.));
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Top").is_none(),
            "unpinned top hides after the slide"
        );
        view.update(cx, |harness, _| {
            assert_eq!(harness.pin_events.get(), 2);
        });
    }

    /// The story's live configuration: four side nodes at once, and builder
    /// values changed between renders the way a control panel changes them.
    /// A zero trigger disables the mouse mid-flight, and a new duration
    /// lands on the next flip (K-4, K-7).
    struct LiveHarness {
        trigger_px: f32,
        duration_ms: u64,
    }

    impl Render for LiveHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(
                HiddenSidesPane::new("hs-live")
                    .w(px(200.))
                    .h(px(100.))
                    .trigger_distance(px(self.trigger_px))
                    .animation_duration(Duration::from_millis(self.duration_ms))
                    .content(div())
                    .top(div().w_full().h(px(24.)).bg(gpui::black()))
                    .right(div().w(px(40.)).h_full().bg(gpui::black()))
                    .bottom(div().w_full().h(px(24.)).bg(gpui::black()))
                    .left(div().w(px(60.)).h_full().bg(gpui::black())),
            )
        }
    }

    #[gpui::test]
    fn test_hidden_sides_live_options(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|_, _| LiveHarness {
            trigger_px: 16.,
            duration_ms: 200,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let pane = cx.debug_bounds("hidden-sides-pane-root").unwrap();
        let flip = Duration::from_millis(540);

        // Each of the four edges shows its own node and hides the others
        // (single-side rule) when the pointer enters that edge.
        let cases = [
            (
                point(pane.origin.x + px(8.), pane.origin.y + px(50.)),
                "hidden-side-Left",
            ),
            (
                point(pane.origin.x + px(192.), pane.origin.y + px(50.)),
                "hidden-side-Right",
            ),
            (
                point(pane.origin.x + px(100.), pane.origin.y + px(8.)),
                "hidden-side-Top",
            ),
            (
                point(pane.origin.x + px(100.), pane.origin.y + px(92.)),
                "hidden-side-Bottom",
            ),
        ];
        for (pos, selector) in cases {
            cx.simulate_mouse_move(pos, None, Modifiers::default());
            cx.executor().advance_clock(flip);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let node = cx.debug_bounds(selector).expect("side node visible");
            assert!(
                node.size.width > px(0.) || node.size.height > px(0.),
                "{selector}"
            );
        }

        // Setting the trigger to zero through the state (what the control
        // panel does) turns the mouse rules off mid-flight.
        view.update(cx, |harness, cx| {
            harness.trigger_px = 0.;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_move(
            point(pane.origin.x + px(8.), pane.origin.y + px(50.)),
            None,
            Modifiers::default(),
        );
        cx.executor().advance_clock(flip);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("hidden-side-Left").is_none(),
            "trigger 0 set through the state disables the mouse rules"
        );

        // A longer duration is live too: at 520ms the slide is still
        // partially outside the pane; after the slide finishes the node
        // rests exactly on the pane edge.
        view.update(cx, |harness, cx| {
            harness.trigger_px = 16.;
            harness.duration_ms = 800;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_move(
            point(pane.origin.x + px(8.), pane.origin.y + px(50.)),
            None,
            Modifiers::default(),
        );
        cx.executor().advance_clock(Duration::from_millis(520));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let sliding = cx.debug_bounds("hidden-side-Left").expect("slide running");
        assert!(
            sliding.origin.x < pane.origin.x,
            "the node is still traveling: {sliding:?} vs {pane:?}"
        );
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let done = cx.debug_bounds("hidden-side-Left").expect("slide finished");
        assert_eq!(done.origin.x, pane.origin.x);
    }
}
