//! A pane that hides extra nodes along its four edges and slides them over
//! the content when the pointer nears the edge — a GPUI Kit port of
//! ControlsFX's `HiddenSidesPane` (BSD-3-Clause, behavior reference only).
//!
//! ```text
//! HiddenSidesPane::new("tools")
//!     .content(v_flex().child("Editor"))
//!     .top(h_flex().child("Toolbar"))
//!     .side_size(PaneSide::Left, rems(8.))
//! ```
//!
//! A caller-owned [`pinned_side`] keeps a side open and suspends the mouse
//! rules; every edge with a node also renders a thin focusable grip that
//! toggles the pin from the keyboard (Tab, then Enter/Space) and projects
//! `aria-expanded`, because hover is never the only path. Motion uses the
//! theme's fast duration and enter/exit curves; a retarget resumes from the
//! sampled value.
//!
//! [`pinned_side`]: HiddenSidesPane::pinned_side

use std::{cell::RefCell, rc::Rc, sync::Arc};

use gpui::{
    AbsoluteLength, App, Bounds, DefiniteLength, ElementId, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, MouseMoveEvent, ParentElement as _, Pixels, Point,
    RenderOnce, Role, SharedString, StatefulInteractiveElement as _, Styled, Window, canvas,
    prelude::FluentBuilder as _, px, rems,
};
use gpui_base::{Transition, transition};

use crate::{ActiveTheme, ElementExt as _, StyledExt as _};

/// One of the four physical edges of a [`HiddenSidesPane`]. Physical, not
/// logical: `Left` sits on the left edge in every layout direction.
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
    /// All sides in the reference constructor order, with their lowercase
    /// names for ids, labels and debug selectors.
    pub(crate) const ALL: [PaneSide; 4] = [Self::Top, Self::Right, Self::Bottom, Self::Left];
    pub(crate) const NAMES: [&'static str; 4] = ["top", "right", "bottom", "left"];

    /// The index into side-indexed storage.
    pub(crate) fn ix(self) -> usize {
        self as usize
    }
}

/// A pane with up to four hidden side nodes that slide over its content.
/// All fields are private; construct with [`HiddenSidesPane::new`].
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
}

impl HiddenSidesPane {
    /// Create an empty pane: no content, no side nodes, a `16px` mouse
    /// trigger and `rems(6)` side sizes.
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

    /// How far out the given side's node sits when hidden; it slides over
    /// exactly `size × visibility` of this travel. Default: `rems(6)`.
    pub fn side_size(mut self, side: PaneSide, size: impl Into<DefiniteLength>) -> Self {
        self.side_sizes[side.ix()] = size.into();
        self
    }

    /// Pin a side open, decided by the caller. While a side is pinned the
    /// mouse rules never fire. Default: `None`.
    pub fn pinned_side(mut self, side: Option<PaneSide>) -> Self {
        self.pinned_side = side;
        self
    }

    /// Observe the pinned side as the pane settles it, and receive the edge
    /// grips' keyboard toggle requests: the reported value is the requested
    /// next pin, not a confirmation.
    pub fn on_pinned_change<F>(mut self, on_pinned_change: F) -> Self
    where
        F: Fn(&Option<PaneSide>, &mut Window, &mut App) + 'static,
    {
        self.on_pinned_change = Some(Rc::new(on_pinned_change));
        self
    }
}

impl Styled for HiddenSidesPane {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

/// Interaction state kept across renders: the pane's bounds, the mouse's
/// open wish, the pinned side reported last, and each side node's bounds so
/// hovering an open node's own body starts no hide.
#[derive(Clone, Default)]
struct PaneRuntime {
    bounds: Bounds<Pixels>,
    shown: Option<PaneSide>,
    prev_pinned: Option<PaneSide>,
    side_bounds: [Bounds<Pixels>; 4],
}

fn child_id(id: &ElementId, name: &'static str) -> ElementId {
    ElementId::NamedChild(Arc::new(id.clone()), name.into())
}

/// Anchor `node` at `side`'s edge, pushed out by `travel` with extent `size`
/// along the edge's axis. Shared by the pinned edge grips (`travel = 0`) and
/// the sliding layers.
fn place(side: PaneSide, travel: Pixels, size: Pixels) -> gpui::Div {
    match side {
        PaneSide::Top => gpui::div()
            .absolute()
            .top(-travel)
            .left_0()
            .right_0()
            .h(size),
        PaneSide::Bottom => gpui::div()
            .absolute()
            .bottom(-travel)
            .left_0()
            .right_0()
            .h(size),
        PaneSide::Left => gpui::div()
            .absolute()
            .left(-travel)
            .top_0()
            .bottom_0()
            .w(size),
        PaneSide::Right => gpui::div()
            .absolute()
            .right(-travel)
            .top_0()
            .bottom_0()
            .w(size),
    }
}

/// Which side the pointer is in: the reference's `getSide` region test —
/// fixed L→R→T→B priority, only among edges that have a node; `trigger <= 0`
/// turns every mouse rule off.
fn side_at(
    pane_bounds: &Bounds<Pixels>,
    position: Point<Pixels>,
    trigger: Pixels,
    present: &[bool; 4],
) -> Option<PaneSide> {
    if trigger <= px(0.) || !pane_bounds.contains(&position) {
        return None;
    }
    let local = position - pane_bounds.origin;
    let side = if local.x <= trigger {
        PaneSide::Left
    } else if local.x > pane_bounds.size.width - trigger {
        PaneSide::Right
    } else if local.y <= trigger {
        PaneSide::Top
    } else if local.y > pane_bounds.size.height - trigger {
        PaneSide::Bottom
    } else {
        return None;
    };
    present[side.ix()].then_some(side)
}

/// The pointer flow is window-level (root.rs:742 pattern): element-level
/// handlers never fired in real windows, so one move listener registers from
/// a paint hook every frame. A pinned pane and a zero trigger skip it.
fn register_pointer_flow(
    window: &mut Window,
    runtime: &Entity<Rc<RefCell<PaneRuntime>>>,
    trigger: Pixels,
    pinned: Option<PaneSide>,
    present: [bool; 4],
) {
    window.on_mouse_event::<MouseMoveEvent>({
        let runtime = runtime.clone();
        move |event, phase, _, cx| {
            if !phase.bubble() || pinned.is_some() || trigger <= px(0.) {
                return;
            }
            runtime.update(cx, |runtime, cx| {
                let mut runtime = runtime.borrow_mut();
                let side = side_at(&runtime.bounds, event.position, trigger, &present);
                // Hovering the open node's own body starts no hide.
                let next = side.or_else(|| {
                    runtime
                        .shown
                        .filter(|shown| runtime.side_bounds[shown.ix()].contains(&event.position))
                });
                if runtime.shown != next {
                    runtime.shown = next;
                    cx.notify();
                }
            });
        }
    });
}

/// Tab stops for the edge grips: the handle itself must say `tab_stop`, an
/// element's own tab_stop does not apply to a tracked handle.
fn grip_handles(_: &mut Window, cx: &mut gpui::Context<[FocusHandle; 4]>) -> [FocusHandle; 4] {
    std::array::from_fn(|_| cx.focus_handle().tab_stop(true))
}

impl RenderOnce for HiddenSidesPane {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let motion = cx.theme().motion_tokens();
        let duration = motion.duration_fast;
        let (easing_enter, easing_exit) = (motion.easing_enter.clone(), motion.easing_exit.clone());
        let muted = cx.theme().muted;

        let runtime = window.use_keyed_state(child_id(&self.id, "runtime"), cx, |_, _| {
            Rc::new(RefCell::new(PaneRuntime::default()))
        });
        let grips = window.use_keyed_state(child_id(&self.id, "grips"), cx, grip_handles);

        // Report a caller-side pin change exactly once; the caller owns the
        // value and writes it back through `pinned_side`.
        let prev_pinned = runtime.read(cx).borrow().prev_pinned;
        if prev_pinned != self.pinned_side {
            runtime.update(cx, |runtime, _| {
                let mut runtime = runtime.borrow_mut();
                runtime.prev_pinned = self.pinned_side;
                // A pin change voids the stale mouse wish: an unpin while the
                // pointer is parked away would otherwise resurface it.
                runtime.shown = None;
            });
            if let Some(report) = self.on_pinned_change.clone() {
                (report)(&self.pinned_side, window, cx);
            }
        }

        let shown = self.pinned_side.or_else(|| runtime.read(cx).borrow().shown);
        let present: [bool; 4] = std::array::from_fn(|ix| self.sides[ix].is_some());
        let mut layers = Vec::new();
        let mut grip_elements = Vec::new();
        for side in PaneSide::ALL {
            let Some(node) = self.sides[side.ix()].take() else {
                continue;
            };
            let name = PaneSide::NAMES[side.ix()];
            let is_pinned = self.pinned_side == Some(side);
            let next_pin = (!is_pinned).then_some(side);
            let grip = place(side, px(0.), px(4.))
                .id((self.id.clone(), name))
                .occlude()
                .track_focus(&grips.read(cx)[side.ix()])
                .role(Role::Button)
                .aria_expanded(is_pinned)
                .aria_label(SharedString::from(format!("Pin {name} edge")))
                .hover(move |style| style.bg(muted))
                .focus_visible(move |style| style.bg(muted))
                .when(is_pinned, |grip| grip.bg(muted))
                .on_click({
                    let report = self.on_pinned_change.clone();
                    move |_, window, cx| {
                        if let Some(report) = report.clone() {
                            (report)(&next_pin, window, cx)
                        }
                    }
                });
            grip_elements.push(grip.into_any_element());

            let open = shown == Some(side);
            let (target, easing) = if open {
                (1.0, easing_enter.clone())
            } else {
                (0.0, easing_exit.clone())
            };
            let vis = transition(
                (self.id.clone(), name),
                target,
                Transition::new(duration).easing(easing),
                window,
                cx,
            );
            // A hidden node is not laid out at all, like the reference's
            // `setVisible(visibility > 0)`.
            if vis <= 0.0 {
                continue;
            }
            let bounds = runtime.read(cx).borrow().bounds;
            let base = match side {
                PaneSide::Top | PaneSide::Bottom => bounds.size.width,
                PaneSide::Left | PaneSide::Right => bounds.size.height,
            };
            let size =
                self.side_sizes[side.ix()].to_pixels(AbsoluteLength::from(base), window.rem_size());
            let layer = place(side, size * (1.0 - vis), size)
                .debug_selector(move || format!("hidden-side-{name}"))
                .occlude()
                .on_prepaint({
                    let runtime = runtime.clone();
                    move |bounds, _, cx| {
                        runtime.update(cx, |runtime, _| {
                            runtime.borrow_mut().side_bounds[side.ix()] = bounds
                        });
                    }
                })
                .child(node);
            layers.push(layer.into_any_element());
        }

        gpui::div()
            .id(self.id.clone())
            .debug_selector(|| "hidden-sides-pane-root".into())
            .flex_1()
            .min_w_0()
            // The pane clips its own bounds: side nodes travel outside them
            // but never paint outside them.
            .overflow_hidden()
            .refine_style(&self.style)
            .on_prepaint({
                let runtime = runtime.clone();
                move |bounds, _, cx| {
                    runtime.update(cx, |runtime, _| runtime.borrow_mut().bounds = bounds)
                }
            })
            .child(canvas(|_, _, _| {}, {
                let runtime = runtime.clone();
                let trigger = self.trigger_distance;
                let pinned = self.pinned_side;
                move |_, _, window, _| {
                    // Register at paint phase: window listeners are cleared
                    // every frame.
                    register_pointer_flow(window, &runtime, trigger, pinned, present);
                }
            }))
            .when_some(self.content, |root, content| root.child(content))
            .children(grip_elements)
            .children(layers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Render, TestAppContext,
        VisualTestContext, div, point, size,
    };
    use std::{cell::RefCell as TestCell, time::Duration};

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
            .side_size(PaneSide::Left, rems(8.));
        assert_eq!(pane.trigger_distance, px(24.));
        assert_eq!(pane.pinned_side, Some(PaneSide::Left));
        assert_eq!(
            pane.side_sizes[PaneSide::Left.ix()],
            DefiniteLength::from(rems(8.))
        );
        assert!(PaneSide::ALL.iter().all(|s| pane.sides[s.ix()].is_some()));

        let plain = HiddenSidesPane::new("pane");
        assert_eq!(plain.trigger_distance, px(16.));
        assert_eq!(plain.pinned_side, None);
        assert_eq!(
            plain.side_sizes[PaneSide::Top.ix()],
            DefiniteLength::from(rems(6.))
        );
        assert!(PaneSide::ALL.iter().all(|s| plain.sides[s.ix()].is_none()));
    }

    /// The reference's `getSide` region test: fixed L→R→T→B priority, and a
    /// missing side node or a non-positive trigger is a no-op.
    #[test]
    fn test_hidden_sides_side_at() {
        let pane = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(100.)));
        let trigger = px(16.);
        let all = [true; 4];
        let cases = [
            (point(px(8.), px(8.)), Some(PaneSide::Left)),
            (point(px(192.), px(8.)), Some(PaneSide::Right)),
            (point(px(50.), px(8.)), Some(PaneSide::Top)),
            (point(px(50.), px(92.)), Some(PaneSide::Bottom)),
            (point(px(50.), px(50.)), None),
            (point(px(220.), px(50.)), None),
        ];
        for (position, expected) in cases {
            assert_eq!(side_at(&pane, position, trigger, &all), expected);
        }

        // Only the left node exists: hovering the right edge is a no-op.
        let left_only = [false, false, false, true];
        let cases = [
            (point(px(8.), px(50.)), Some(PaneSide::Left)),
            (point(px(192.), px(50.)), None),
        ];
        for (position, expected) in cases {
            assert_eq!(side_at(&pane, position, trigger, &left_only), expected);
        }

        // A zero (or negative) trigger disables the mouse rules entirely.
        for trigger in [px(0.), px(-1.)] {
            assert_eq!(side_at(&pane, point(px(8.), px(8.)), trigger, &all), None);
        }
    }

    struct Harness {
        pinned: Option<PaneSide>,
        events: Rc<TestCell<Vec<Option<PaneSide>>>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let events = self.events.clone();
            div().p(px(4.)).child(
                HiddenSidesPane::new("hs")
                    .w(px(200.))
                    .h(px(100.))
                    .content(div())
                    .left(div().w(rems(6.)).h_full().bg(gpui::black()))
                    .pinned_side(self.pinned)
                    .on_pinned_change(move |side, _, _| events.borrow_mut().push(*side)),
            )
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn hover(cx: &mut VisualTestContext, pane: Bounds<Pixels>, dx: f32, dy: f32) {
        cx.simulate_mouse_move(
            point(pane.origin.x + px(dx), pane.origin.y + px(dy)),
            None,
            Modifiers::default(),
        );
    }

    /// A full Enter key press on the focused element.
    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    /// Mouse rules on the only present edge and the grip's keyboard pin
    /// toggle that the mouse cannot undo.
    #[gpui::test]
    fn test_hidden_sides_mouse_and_keyboard_pin(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let events = Rc::new(TestCell::new(Vec::new()));
        let (view, mut cx) = cx.add_window_view({
            let events = events.clone();
            move |_, _| Harness {
                pinned: None,
                events,
            }
        });
        draw(&mut cx);
        let pane = cx.debug_bounds("hidden-sides-pane-root").unwrap();
        let slide = Duration::from_millis(120);

        // Approaching the left edge slides the node in.
        hover(&mut cx, pane, 10., 50.);
        cx.executor().advance_clock(slide);
        draw(&mut cx);
        assert!(cx.debug_bounds("hidden-side-left").is_some());

        // Keyboard path: Tab reaches the left edge grip, Enter pins the side,
        // and the mouse rules cannot unpin it.
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.draw(cx).clear(cx);
            assert!(
                window.focused(cx).is_some(),
                "Tab reaches the left edge grip"
            );
        });
        press(&mut cx, "enter");
        assert_eq!(events.borrow().last(), Some(&Some(PaneSide::Left)));
        view.update(cx, |harness, cx| {
            harness.pinned = Some(PaneSide::Left);
            cx.notify();
        });
        draw(&mut cx);
        cx.executor().advance_clock(slide);
        draw(&mut cx);
        assert!(cx.debug_bounds("hidden-side-left").is_some());
        hover(&mut cx, pane, 100., 50.);
        cx.executor().advance_clock(slide);
        draw(&mut cx);
        assert!(
            cx.debug_bounds("hidden-side-left").is_some(),
            "a pinned side ignores the mouse rules"
        );

        // Space unpins through the same report, like Enter; the caller
        // clears the pin and the node slides away.
        press(&mut cx, "space");
        assert_eq!(events.borrow().last(), Some(&None));
        view.update(cx, |harness, cx| {
            harness.pinned = None;
            cx.notify();
        });
        draw(&mut cx);
        cx.executor().advance_clock(slide);
        draw(&mut cx);
        assert!(cx.debug_bounds("hidden-side-left").is_none());
    }
}
