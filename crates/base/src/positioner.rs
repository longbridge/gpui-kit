//! Shared popup positioning.
//!
//! Every anchored surface in Base resolves its position here so that flipping,
//! alignment, and viewport clamping cannot drift apart between popups,
//! tooltips, and menus.

use gpui::{
    Anchor, AnyElement, App, Bounds, Decorations, Display, Edges, Element, ElementId,
    GlobalElementId, Half as _, HitboxBehavior, InspectorElementId, LayoutId, ParentElement,
    Pixels, Point, Position, Size, Style, Window, point, px,
};

use crate::{LayoutDirection, Placement, beyond_window::beyond_window_area};
use std::{cell::Cell, rc::Rc};

/// Alignment of a popup along the side it is placed on.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Align {
    /// Align with the trigger's leading edge.
    Start,
    /// Center on the trigger.
    #[default]
    Center,
    /// Align with the trigger's trailing edge.
    End,
}

/// How a popup derives its position.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Strategy {
    /// Place `anchor`'s corner of the popup at `position`, then clamp into the
    /// viewport. This reproduces GPUI's `anchored` corner behavior and does not
    /// flip to the opposite side.
    Corner {
        anchor: Anchor,
        position: Point<Pixels>,
    },
    /// Place the popup on `placement`'s side of the trigger, flipping to the
    /// opposite side when it does not fit, then clamp into the viewport.
    Side {
        trigger_bounds: Bounds<Pixels>,
        placement: Option<Placement>,
        align: Align,
        offset: Pixels,
    },
}

impl Align {
    /// The physical alignment along the horizontal axis: `Start` is the
    /// left edge in LTR and the right edge in RTL.
    fn horizontal(self, direction: LayoutDirection) -> Self {
        match (self, direction) {
            (Align::Start, LayoutDirection::Rtl) => Align::End,
            (Align::End, LayoutDirection::Rtl) => Align::Start,
            (align, _) => align,
        }
    }
}

/// The bounds a popup resolved to, and the side it ended up on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedPosition {
    /// Final popup bounds in window coordinates.
    pub bounds: Bounds<Pixels>,
    /// The side the popup was placed on. `None` for corner positioning, which
    /// has no notion of a side.
    pub placement: Option<Placement>,
}

/// An unstyled element that positions its children as an anchored popup.
///
/// This owns measurement, side selection, alignment, and viewport clamping. It
/// installs no presentation of its own and adds no wrapper element around its
/// children.
pub struct Positioner {
    strategy: Strategy,
    corner_position: Option<Rc<Cell<Point<Pixels>>>>,
    on_position: Option<Box<dyn Fn(ResolvedPosition)>>,
    margin: Pixels,
    boundary: Option<Bounds<Pixels>>,
    occlude: bool,
    in_deferred: bool,
    children: Vec<AnyElement>,
}

#[doc(hidden)]
pub struct PositionerState {
    child_layout_ids: Vec<LayoutId>,
}

impl Positioner {
    /// Places the popup on a side of `trigger_bounds`, flipping when needed.
    pub fn side(trigger_bounds: Bounds<Pixels>) -> Self {
        Self {
            strategy: Strategy::Side {
                trigger_bounds,
                placement: None,
                align: Align::Center,
                offset: px(0.),
            },
            corner_position: None,
            on_position: None,
            margin: px(4.),
            boundary: None,
            occlude: false,
            in_deferred: false,
            children: Vec::new(),
        }
    }

    /// Places `anchor`'s corner of the popup at `position`.
    ///
    /// This is the corner-anchoring path used by triggers that were written
    /// against GPUI's `anchored` element. It clamps into the viewport without
    /// changing the requested anchor.
    pub fn corner(anchor: Anchor, position: Point<Pixels>) -> Self {
        Self {
            strategy: Strategy::Corner { anchor, position },
            corner_position: None,
            on_position: None,
            margin: px(4.),
            boundary: None,
            occlude: false,
            in_deferred: false,
            children: Vec::new(),
        }
    }

    /// Updates the requested corner position.
    ///
    /// This is useful when an animation moves an already-composed popup. It
    /// has no effect on a side-positioned popup.
    pub fn position(mut self, position: Point<Pixels>) -> Self {
        if let Strategy::Corner {
            position: current, ..
        } = &mut self.strategy
        {
            *current = position;
        }
        self
    }

    /// Sets the preferred side. Only meaningful for [`Positioner::side`].
    pub fn placement(mut self, placement: Placement) -> Self {
        if let Strategy::Side {
            placement: slot, ..
        } = &mut self.strategy
        {
            *slot = Some(placement);
        }
        self
    }

    /// Sets the alignment along the chosen side. Only meaningful for
    /// [`Positioner::side`].
    pub fn align(mut self, align: Align) -> Self {
        if let Strategy::Side { align: slot, .. } = &mut self.strategy {
            *slot = align;
        }
        self
    }

    /// Sets the gap between the trigger and the popup. Only meaningful for
    /// [`Positioner::side`].
    pub fn offset(mut self, offset: Pixels) -> Self {
        if let Strategy::Side { offset: slot, .. } = &mut self.strategy {
            *slot = offset;
        }
        self
    }

    // Read after trigger prepaint so an open popup follows a moving trigger.
    pub(crate) fn tracked_corner_position(mut self, position: Rc<Cell<Point<Pixels>>>) -> Self {
        self.corner_position = Some(position);
        self
    }

    /// Observe resolved geometry before children prepaint.
    pub fn on_position(mut self, callback: impl Fn(ResolvedPosition) + 'static) -> Self {
        self.on_position = Some(Box::new(callback));
        self
    }

    /// Blocks the mouse over the positioned popup.
    ///
    /// Off by default, because a tooltip that swallowed the pointer would
    /// un-hover the very trigger keeping it open. An interactive surface — a
    /// popover, a menu, a dropdown — wants it on: what the surface covers is
    /// the surface's, not the panel underneath.
    pub fn occlude(mut self) -> Self {
        self.occlude = true;
        self
    }

    /// Tells that the popup is in a `deferred` with no view between the two, so
    /// it is always drawn with what is in it and needs no id. See [`in_popup`].
    #[doc(hidden)]
    pub fn in_deferred(mut self) -> Self {
        self.in_deferred = true;
        self
    }

    /// Sets the minimum distance kept between the popup and the viewport edge.
    pub fn margin(mut self, margin: Pixels) -> Self {
        self.margin = margin;
        self
    }

    /// Keeps the popup inside `boundary`, in window coordinates, instead of
    /// the whole viewport: it flips and clamps against the boundary's edges.
    /// The viewport's margin still applies where the boundary reaches it.
    pub fn boundary(mut self, boundary: Bounds<Pixels>) -> Self {
        self.boundary = Some(boundary);
        self
    }
}

/// `margin` grown so that it also keeps clear of what lies outside
/// `boundary`.
fn boundary_margin(
    margin: Edges<Pixels>,
    boundary: Bounds<Pixels>,
    viewport_size: Size<Pixels>,
) -> Edges<Pixels> {
    Edges {
        top: margin.top.max(boundary.top()),
        right: margin.right.max(viewport_size.width - boundary.right()),
        bottom: margin.bottom.max(viewport_size.height - boundary.bottom()),
        left: margin.left.max(boundary.left()),
    }
}

/// `margin` kept inside `area`, a layer's room beyond its window in window
/// coordinates, expressed as the viewport size and margin the resolver takes:
/// a viewport that ends where `area` does, with margins that start where it
/// starts.
fn area_limits(area: Bounds<Pixels>, margin: Pixels) -> (Size<Pixels>, Edges<Pixels>) {
    (
        Size::new(area.right(), area.bottom()),
        Edges {
            top: area.top() + margin,
            right: margin,
            bottom: margin,
            left: area.left() + margin,
        },
    )
}

/// The part of the window's viewport that is frame rather than content, per
/// side.
///
/// A window drawn with client-side decorations pads its content by the client
/// inset to make room for a shadow, except along an edge that is tiled against
/// the screen, where the frame draws no shadow and the content runs to the
/// viewport edge. `Window::client_inset` is the one value on every side (the
/// platform needs it stable across tiling changes to size the window), so the
/// tiling is what says where it actually applies. A server-decorated window
/// has no frame of its own.
fn frame_insets(decorations: Decorations, client_inset: Pixels) -> Edges<Pixels> {
    match decorations {
        Decorations::Server => Edges::default(),
        Decorations::Client { tiling } => Edges {
            top: if tiling.top { px(0.) } else { client_inset },
            right: if tiling.right { px(0.) } else { client_inset },
            bottom: if tiling.bottom { px(0.) } else { client_inset },
            left: if tiling.left { px(0.) } else { client_inset },
        },
    }
}

/// Resolves the bounds of a popup of `popup_size`.
///
/// Side placement picks the preferred side when the popup fits, otherwise the
/// opposite side, otherwise whichever side has more room. The result is always
/// clamped into the viewport, keeping `margin` from each edge.
#[cfg(test)]
fn resolve(
    strategy: Strategy,
    popup_size: Size<Pixels>,
    viewport_size: Size<Pixels>,
    margin: Edges<Pixels>,
) -> ResolvedPosition {
    resolve_in(
        strategy,
        popup_size,
        viewport_size,
        margin,
        LayoutDirection::Ltr,
    )
}

/// [`resolve`] for a layout direction: horizontal [`Align::Start`] and
/// [`Align::End`] follow it, while [`Placement`] sides stay physical.
fn resolve_in(
    strategy: Strategy,
    popup_size: Size<Pixels>,
    viewport_size: Size<Pixels>,
    margin: Edges<Pixels>,
    direction: LayoutDirection,
) -> ResolvedPosition {
    match strategy {
        Strategy::Corner { anchor, position } => ResolvedPosition {
            bounds: clamp(
                Bounds::from_anchor_and_size(anchor, position, popup_size),
                viewport_size,
                margin,
            ),
            placement: None,
        },
        Strategy::Side {
            trigger_bounds,
            placement,
            align,
            offset,
        } => {
            let placement = resolve_placement(
                trigger_bounds,
                popup_size,
                offset,
                viewport_size,
                margin,
                placement,
            );
            let origin = side_origin(
                trigger_bounds,
                popup_size,
                placement,
                align,
                offset,
                direction,
            );
            ResolvedPosition {
                bounds: clamp(Bounds::new(origin, popup_size), viewport_size, margin),
                placement: Some(placement),
            }
        }
    }
}

/// The side to place the popup on. A side fits when it has room for the
/// popup and the `offset` gap before it.
fn resolve_placement(
    trigger_bounds: Bounds<Pixels>,
    popup_size: Size<Pixels>,
    offset: Pixels,
    viewport_size: Size<Pixels>,
    margin: Edges<Pixels>,
    preferred: Option<Placement>,
) -> Placement {
    let popup_size = Size::new(popup_size.width + offset, popup_size.height + offset);
    let right_limit = (viewport_size.width - margin.right).max(margin.left);
    let bottom_limit = (viewport_size.height - margin.bottom).max(margin.top);
    let available_left = (trigger_bounds.left() - margin.left).max(px(0.));
    let available_right = (right_limit - trigger_bounds.right()).max(px(0.));
    let available_above = (trigger_bounds.top() - margin.top).max(px(0.));
    let available_below = (bottom_limit - trigger_bounds.bottom()).max(px(0.));

    match preferred {
        Some(Placement::Right) if popup_size.width <= available_right => Placement::Right,
        Some(Placement::Right) if popup_size.width <= available_left => Placement::Left,
        Some(Placement::Right) if available_right >= available_left => Placement::Right,
        Some(Placement::Right) => Placement::Left,
        Some(Placement::Left) if popup_size.width <= available_left => Placement::Left,
        Some(Placement::Left) if popup_size.width <= available_right => Placement::Right,
        Some(Placement::Left) if available_left >= available_right => Placement::Left,
        Some(Placement::Left) => Placement::Right,
        Some(Placement::Bottom) if popup_size.height <= available_below => Placement::Bottom,
        Some(Placement::Bottom) if popup_size.height <= available_above => Placement::Top,
        Some(Placement::Bottom) if available_below >= available_above => Placement::Bottom,
        Some(Placement::Bottom) => Placement::Top,
        Some(Placement::Top) | None if popup_size.height <= available_above => Placement::Top,
        Some(Placement::Top) | None if popup_size.height <= available_below => Placement::Bottom,
        Some(Placement::Top) | None if available_below >= available_above => Placement::Bottom,
        Some(Placement::Top) | None => Placement::Top,
    }
}

fn side_origin(
    trigger_bounds: Bounds<Pixels>,
    popup_size: Size<Pixels>,
    placement: Placement,
    align: Align,
    offset: Pixels,
    direction: LayoutDirection,
) -> Point<Pixels> {
    let aligned_x = match align.horizontal(direction) {
        Align::Start => trigger_bounds.left(),
        Align::Center => trigger_bounds.center().x - popup_size.width.half(),
        Align::End => trigger_bounds.right() - popup_size.width,
    };
    let aligned_y = match align {
        Align::Start => trigger_bounds.top(),
        Align::Center => trigger_bounds.center().y - popup_size.height.half(),
        Align::End => trigger_bounds.bottom() - popup_size.height,
    };

    match placement {
        Placement::Top => point(aligned_x, trigger_bounds.top() - popup_size.height - offset),
        Placement::Bottom => point(aligned_x, trigger_bounds.bottom() + offset),
        Placement::Left => point(trigger_bounds.left() - popup_size.width - offset, aligned_y),
        Placement::Right => point(trigger_bounds.right() + offset, aligned_y),
    }
}

fn clamp(
    mut bounds: Bounds<Pixels>,
    viewport_size: Size<Pixels>,
    margin: Edges<Pixels>,
) -> Bounds<Pixels> {
    let right_limit = (viewport_size.width - margin.right).max(margin.left);
    let bottom_limit = (viewport_size.height - margin.bottom).max(margin.top);

    if bounds.right() > right_limit {
        bounds.origin.x -= bounds.right() - right_limit;
    }
    if bounds.left() < margin.left {
        bounds.origin.x = margin.left;
    }
    if bounds.bottom() > bottom_limit {
        bounds.origin.y -= bounds.bottom() - bottom_limit;
    }
    if bounds.top() < margin.top {
        bounds.origin.y = margin.top;
    }

    bounds
}

/// The id a [`Positioner`] adds to the path of what it places, with GPUI Fast
/// and outside a `deferred`.
const POSITIONER_ID: &str = "gpui_base::positioner::Positioner";

thread_local! {
    /// Whether a [`Positioner`] lays out or prepaints its children right now.
    static PLACING: Cell<bool> = const { Cell::new(false) };
}

/// Lays out or prepaints the children of a [`Positioner`].
fn placing<R>(f: impl FnOnce() -> R) -> R {
    let outer = PLACING.replace(true);
    let result = f();
    PLACING.set(outer);
    result
}

/// Whether the view rendering right now is placed by a [`Positioner`], which
/// keeps it off the window's edges, rather than being part of the page.
///
/// True at any depth: a whole page shown inside a popup is in it too.
///
/// GPUI Fast can draw a view again without what is around it, unless a
/// `deferred` is. There this is also read from the element's path, which costs
/// every element in the popup a longer one, so only a [`Positioner`] that may
/// need it adds its id.
#[doc(hidden)]
pub fn in_popup(window: &mut Window) -> bool {
    if PLACING.get() || !cfg!(feature = "gpui-fast") {
        return PLACING.get();
    }
    let positioner = ElementId::from(POSITIONER_ID);
    window.with_global_id("in-popup".into(), |path, _| path.contains(&positioner))
}

impl ParentElement for Positioner {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Element for Positioner {
    type RequestLayoutState = PositionerState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        // See `in_popup`.
        (cfg!(feature = "gpui-fast") && !self.in_deferred).then(|| POSITIONER_ID.into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // A popup is never its select root's trigger, even though `deferred`
        // lays it out inside the root.
        let child_layout_ids = crate::select::outside_triggers(|| {
            placing(|| {
                self.children
                    .iter_mut()
                    .map(|child| child.request_layout(window, cx))
                    .collect::<Vec<_>>()
            })
        });
        let layout_id = window.request_layout(
            Style {
                position: Position::Absolute,
                display: Display::Flex,
                ..Style::default()
            },
            child_layout_ids.iter().copied(),
            cx,
        );

        (layout_id, PositionerState { child_layout_ids })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if request_layout.child_layout_ids.is_empty() {
            return;
        }

        let mut child_min = point(Pixels::MAX, Pixels::MAX);
        let mut child_max = Point::default();
        for child_layout_id in &request_layout.child_layout_ids {
            let child_bounds = window.layout_bounds(*child_layout_id);
            child_min = child_min.min(&child_bounds.origin);
            child_max = child_max.max(&child_bounds.bottom_right());
        }

        let popup_size = (child_max - child_min).into();
        let mut strategy = self.strategy;
        if let (Strategy::Corner { position, .. }, Some(tracked)) =
            (&mut strategy, &self.corner_position)
        {
            *position = tracked.get();
        }
        // A layer shown beyond the window fits the area around it instead,
        // where the window's frame takes no room.
        let (viewport_size, margin) = match beyond_window_area(window) {
            Some(area) => area_limits(area, self.margin),
            None => (
                window.viewport_size(),
                frame_insets(
                    window.window_decorations(),
                    window.client_inset().unwrap_or(px(0.)),
                )
                .map(|inset| *inset + self.margin),
            ),
        };
        let position = resolve_in(
            strategy,
            popup_size,
            viewport_size,
            match self.boundary {
                Some(boundary) => boundary_margin(margin, boundary, viewport_size),
                None => margin,
            },
            LayoutDirection::global(cx),
        );
        if let Some(callback) = &self.on_position {
            callback(position);
        }
        // Ahead of the children so it blocks what is behind the popup without
        // blocking the popup's own content.
        if self.occlude {
            window.insert_hitbox(position.bounds, HitboxBehavior::BlockMouse);
        }

        let offset = position.bounds.origin - bounds.origin;
        let offset = point(offset.x.round(), offset.y.round());

        // A cached view and the rows of a list render as they are prepainted.
        placing(|| {
            window.with_element_offset(offset, |window| {
                for child in &mut self.children {
                    child.prepaint(window, cx);
                }
            })
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for child in &mut self.children {
            child.paint(window, cx);
        }
    }
}

/// Whether the element drawing right now has the id of a [`Positioner`] in its
/// path.
#[cfg(test)]
pub(crate) fn has_positioner_id(window: &mut Window) -> bool {
    window.with_global_id("has-id".into(), |path, _| {
        path.contains(&POSITIONER_ID.into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Tiling;

    const MARGIN: Pixels = px(4.);

    fn trigger(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), Size::new(px(w), px(h)))
    }

    fn viewport() -> Size<Pixels> {
        Size::new(px(500.), px(400.))
    }

    fn side(
        trigger_bounds: Bounds<Pixels>,
        placement: Option<Placement>,
        align: Align,
        popup: Size<Pixels>,
    ) -> ResolvedPosition {
        resolve(
            Strategy::Side {
                trigger_bounds,
                placement,
                align,
                offset: px(0.),
            },
            popup,
            viewport(),
            Edges::all(MARGIN),
        )
    }

    /// What is around a popup is not in it: beside one popup in another, after
    /// a popup with nothing in it, whose prepaint returns early, and after both.
    /// Each popup is in a `deferred` and says so, or neither.
    #[gpui::test]
    fn only_what_a_positioner_places_is_in_a_popup(cx: &mut gpui::TestAppContext) {
        use gpui::{
            AnyView, AppContext as _, Context, Entity, IntoElement, Render, StyleRefinement,
            Styled as _, div,
        };

        struct Probe {
            in_popup: Rc<Cell<Option<bool>>>,
        }
        impl Render for Probe {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.in_popup.set(Some(in_popup(window)));
                div().size(px(10.))
            }
        }

        /// Six probes, drawn as cached views, which render in prepaint, or not.
        struct Host {
            probes: Vec<Entity<Probe>>,
            cached: bool,
            in_deferred: bool,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let probe = |ix: usize| {
                    let probe = self.probes[ix].clone();
                    if self.cached {
                        AnyView::from(probe)
                            .cached(StyleRefinement::default().size(px(10.)))
                            .into_any_element()
                    } else {
                        probe.into_any_element()
                    }
                };
                let popup = |children: Vec<AnyElement>| {
                    let popup =
                        Positioner::corner(Anchor::TopLeft, Point::default()).children(children);
                    if self.in_deferred {
                        gpui::deferred(popup.in_deferred()).into_any_element()
                    } else {
                        popup.into_any_element()
                    }
                };
                div()
                    .child(probe(0))
                    .child(popup(vec![
                        probe(1),
                        popup(vec![probe(2)]),
                        popup(Vec::new()),
                        probe(3),
                    ]))
                    .child(probe(4))
                    .child(popup(Vec::new()))
                    .child(probe(5))
            }
        }

        for (cached, in_deferred) in [(false, false), (false, true), (true, false), (true, true)] {
            let seen: Vec<_> = (0..6).map(|_| Rc::new(Cell::new(None))).collect();
            let (_, cx) = cx.add_window_view(|_, cx| Host {
                probes: seen
                    .iter()
                    .map(|in_popup| {
                        let in_popup = in_popup.clone();
                        cx.new(|_| Probe { in_popup })
                    })
                    .collect(),
                cached,
                in_deferred,
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(
                seen.iter().map(|seen| seen.get()).collect::<Vec<_>>(),
                [false, true, true, true, false, false].map(Some),
                "cached: {cached}, in_deferred: {in_deferred}"
            );
        }
    }

    #[test]
    fn prefers_the_requested_side_when_it_fits() {
        let position = side(
            trigger(200., 200., 40., 20.),
            Some(Placement::Top),
            Align::Center,
            Size::new(px(80.), px(30.)),
        );

        assert_eq!(position.placement, Some(Placement::Top));
        assert_eq!(position.bounds.bottom(), px(200.));
    }

    /// A layer shown beyond the window keeps the side it prefers where the
    /// area around the window has room, and clamps to the area's edges.
    #[test]
    fn an_area_beyond_the_window_replaces_the_viewport() {
        // The 500x400 viewport, in an area reaching 50 above it, 100 before
        // it and 200 past its bottom.
        let area = Bounds::new(point(px(-100.), px(-50.)), Size::new(px(800.), px(650.)));
        let (viewport_size, margin) = area_limits(area, MARGIN);
        let below = |width: f32| {
            resolve(
                Strategy::Side {
                    trigger_bounds: trigger(10., 380., 40., 20.),
                    placement: Some(Placement::Bottom),
                    align: Align::End,
                    offset: px(0.),
                },
                Size::new(px(width), px(100.)),
                viewport_size,
                margin,
            )
        };

        let position = below(80.);
        assert_eq!(position.placement, Some(Placement::Bottom));
        assert_eq!(position.bounds.origin, point(px(-30.), px(400.)));
        assert_eq!(below(200.).bounds.left(), area.left() + MARGIN);
    }

    #[test]
    fn flips_to_the_opposite_side_when_the_preferred_side_does_not_fit() {
        let position = side(
            trigger(200., 10., 40., 20.),
            Some(Placement::Top),
            Align::Center,
            Size::new(px(80.), px(60.)),
        );

        assert_eq!(position.placement, Some(Placement::Bottom));
        assert_eq!(position.bounds.top(), px(30.));
    }

    #[test]
    fn clamps_into_the_viewport_while_keeping_the_flipped_side() {
        let position = side(
            trigger(480., 200., 40., 20.),
            Some(Placement::Bottom),
            Align::Center,
            Size::new(px(120.), px(30.)),
        );

        assert_eq!(position.placement, Some(Placement::Bottom));
        assert_eq!(position.bounds.right(), viewport().width - MARGIN);
    }

    #[test]
    fn alignment_selects_the_leading_center_or_trailing_edge() {
        let trigger_bounds = trigger(200., 200., 100., 20.);
        let popup = Size::new(px(40.), px(30.));

        let start = side(trigger_bounds, Some(Placement::Bottom), Align::Start, popup);
        let center = side(
            trigger_bounds,
            Some(Placement::Bottom),
            Align::Center,
            popup,
        );
        let end = side(trigger_bounds, Some(Placement::Bottom), Align::End, popup);

        assert_eq!(start.bounds.left(), px(200.));
        assert_eq!(center.bounds.left(), px(230.));
        assert_eq!(end.bounds.left(), px(260.));
    }

    #[test]
    fn rtl_aligns_start_with_the_right_edge_of_the_trigger() {
        let strategy = |align| Strategy::Side {
            trigger_bounds: trigger(200., 200., 100., 20.),
            placement: Some(Placement::Bottom),
            align,
            offset: px(0.),
        };
        let popup = Size::new(px(40.), px(30.));
        let resolve_rtl = |align| {
            resolve_in(
                strategy(align),
                popup,
                viewport(),
                Edges::all(MARGIN),
                LayoutDirection::Rtl,
            )
        };

        assert_eq!(resolve_rtl(Align::Start).bounds.right(), px(300.));
        assert_eq!(resolve_rtl(Align::Center).bounds.left(), px(230.));
        assert_eq!(resolve_rtl(Align::End).bounds.left(), px(200.));
    }

    #[test]
    fn side_offset_adds_a_gap_between_trigger_and_popup() {
        let position = resolve(
            Strategy::Side {
                trigger_bounds: trigger(200., 200., 40., 20.),
                placement: Some(Placement::Bottom),
                align: Align::Center,
                offset: px(8.),
            },
            Size::new(px(40.), px(30.)),
            viewport(),
            Edges::all(MARGIN),
        );

        assert_eq!(position.bounds.top(), px(228.));
    }

    #[test]
    fn side_flips_when_the_offset_leaves_no_room() {
        // Below the trigger is 76px, exactly the popup's height, so the 8px
        // gap does not fit there; above there is plenty of room.
        let position = resolve(
            Strategy::Side {
                trigger_bounds: trigger(200., 300., 40., 20.),
                placement: Some(Placement::Bottom),
                align: Align::Center,
                offset: px(8.),
            },
            Size::new(px(40.), px(76.)),
            viewport(),
            Edges::all(MARGIN),
        );

        assert_eq!(position.placement, Some(Placement::Top));
        assert_eq!(position.bounds.bottom(), px(292.));
    }

    #[test]
    fn corner_positioning_places_the_named_corner_and_never_reports_a_side() {
        let position = resolve(
            Strategy::Corner {
                anchor: Anchor::TopLeft,
                position: point(px(100.), px(100.)),
            },
            Size::new(px(40.), px(30.)),
            viewport(),
            Edges::all(MARGIN),
        );

        assert_eq!(position.placement, None);
        assert_eq!(position.bounds.origin, point(px(100.), px(100.)));
    }

    #[test]
    fn corner_positioning_clamps_but_does_not_flip() {
        let position = resolve(
            Strategy::Corner {
                anchor: Anchor::TopLeft,
                position: point(px(480.), px(390.)),
            },
            Size::new(px(40.), px(30.)),
            viewport(),
            Edges::all(MARGIN),
        );

        assert_eq!(position.placement, None);
        assert_eq!(position.bounds.right(), viewport().width - MARGIN);
        assert_eq!(position.bounds.bottom(), viewport().height - MARGIN);
    }

    /// A popup wider than the room beside its anchor is clamped into the
    /// boundary, not merely into the window.
    #[test]
    fn a_boundary_keeps_the_popup_inside_it() {
        let boundary = trigger(100., 0., 300., 400.);
        let margin = boundary_margin(Edges::all(MARGIN), boundary, viewport());
        let corner = |x| Strategy::Corner {
            anchor: Anchor::TopRight,
            position: point(px(x), px(100.)),
        };
        let popup = Size::new(px(200.), px(30.));

        let window_only = resolve(corner(250.), popup, viewport(), Edges::all(MARGIN));
        assert_eq!(window_only.bounds.left(), px(50.));

        let bounded = resolve(corner(250.), popup, viewport(), margin);
        assert_eq!(bounded.bounds.left(), px(100.));

        let side = resolve(
            Strategy::Side {
                trigger_bounds: trigger(360., 200., 30., 20.),
                placement: Some(Placement::Right),
                align: Align::Center,
                offset: px(0.),
            },
            Size::new(px(80.), px(30.)),
            viewport(),
            margin,
        );
        assert_eq!(side.placement, Some(Placement::Left));
        assert!(side.bounds.right() <= px(400.));
    }

    #[test]
    fn a_boundary_past_the_window_edge_keeps_the_window_margin() {
        let boundary = trigger(-50., -50., 600., 500.);
        assert_eq!(
            boundary_margin(Edges::all(MARGIN), boundary, viewport()),
            Edges::all(MARGIN)
        );
    }

    #[test]
    fn corner_position_can_be_updated_without_rebuilding_the_positioner() {
        let positioner = Positioner::corner(Anchor::TopLeft, point(px(10.), px(20.)))
            .position(point(px(30.), px(40.)));

        assert!(matches!(
            positioner.strategy,
            Strategy::Corner {
                position,
                ..
            } if position == point(px(30.), px(40.))
        ));
    }

    /// A tiled edge draws no shadow, so a popup may run right up to the
    /// margin there; an untiled edge keeps the whole client inset as well.
    #[test]
    fn frame_insets_apply_the_client_inset_only_on_untiled_edges() {
        let inset = px(20.);

        assert_eq!(
            frame_insets(Decorations::Server, inset),
            Edges::default(),
            "a server-decorated window has no frame to keep clear of"
        );
        assert_eq!(
            frame_insets(
                Decorations::Client {
                    tiling: Tiling::tiled()
                },
                inset
            ),
            Edges::default(),
            "a window tiled on every side draws no shadow padding"
        );
        assert_eq!(
            frame_insets(
                Decorations::Client {
                    tiling: Tiling {
                        top: false,
                        left: true,
                        right: false,
                        bottom: true,
                    }
                },
                inset
            ),
            Edges {
                top: inset,
                right: inset,
                bottom: px(0.),
                left: px(0.),
            }
        );
    }

    /// The bug this guards: a menu opened from a trigger near the right edge
    /// of a tiled window was pushed inward by the client inset although no
    /// shadow was drawn there, so it no longer lined up with its trigger.
    #[test]
    fn clamping_keeps_only_the_margin_on_a_tiled_edge() {
        let popup = Size::new(px(120.), px(30.));
        // A menu aligned to a trigger that ends 10px short of the right edge.
        let corner = Strategy::Corner {
            anchor: Anchor::TopRight,
            position: point(viewport().width - px(10.), px(100.)),
        };
        let margin = Edges::all(MARGIN);
        let inset = px(20.);

        let tiled = resolve(corner, popup, viewport(), margin);
        assert_eq!(tiled.bounds.right(), viewport().width - px(10.));

        let untiled = resolve(
            corner,
            popup,
            viewport(),
            margin.map(|margin| *margin + inset),
        );
        assert_eq!(untiled.bounds.right(), viewport().width - MARGIN - inset);
    }

    // Migrated from the tooltip module when its private positioning logic was
    // merged into this one. They passed unchanged across that move, which is
    // what proves the merge preserved tooltip placement behavior.
    const WINDOW_MARGIN: Pixels = px(4.);

    fn tooltip_placement(
        trigger_bounds: Bounds<Pixels>,
        popup: Size<Pixels>,
        viewport: Size<Pixels>,
        margin: Pixels,
        placement: Option<Placement>,
    ) -> (Bounds<Pixels>, Placement) {
        let resolved = resolve(
            Strategy::Side {
                trigger_bounds,
                placement,
                align: Align::Center,
                offset: px(0.),
            },
            popup,
            viewport,
            Edges::all(margin),
        );
        (resolved.bounds, resolved.placement.unwrap())
    }

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), Size::new(px(width), px(height)))
    }

    fn size_px(width: f32, height: f32) -> Size<Pixels> {
        Size::new(px(width), px(height))
    }

    #[test]
    fn prefers_above_when_space_allows() {
        let trigger = bounds(100., 80., 80., 24.);
        let position = tooltip_placement(
            trigger,
            size_px(120., 30.),
            size_px(300., 200.),
            WINDOW_MARGIN,
            None,
        );
        assert_eq!(position.1, Placement::Top);
        assert_eq!(position.0.origin, point(px(80.), px(50.)));
    }
    #[test]
    fn flips_and_clamps_on_each_axis() {
        let top = tooltip_placement(
            bounds(24., 4., 120., 32.),
            size_px(240., 32.),
            size_px(520., 260.),
            WINDOW_MARGIN,
            None,
        );
        assert_eq!(top.1, Placement::Bottom);

        let right = tooltip_placement(
            bounds(260., 60., 32., 32.),
            size_px(120., 30.),
            size_px(300., 200.),
            WINDOW_MARGIN,
            Some(Placement::Right),
        );
        assert_eq!(right.1, Placement::Left);

        let left_edge = tooltip_placement(
            bounds(4., 80., 24., 24.),
            size_px(120., 30.),
            size_px(300., 200.),
            WINDOW_MARGIN,
            None,
        );
        assert_eq!(left_edge.0.left(), WINDOW_MARGIN);
    }
    #[test]
    fn places_tooltip_to_the_right() {
        let trigger = bounds(20., 60., 32., 32.);
        let position = tooltip_placement(
            trigger,
            size_px(120., 30.),
            size_px(300., 200.),
            WINDOW_MARGIN,
            Some(Placement::Right),
        );
        assert_eq!(position.1, Placement::Right);
        assert_eq!(position.0.left(), trigger.right());
        assert_eq!(position.0.center().y, trigger.center().y);
    }
    #[test]
    fn right_placement_clamps_vertical_edges() {
        let trigger = bounds(20., 2., 32., 20.);
        let position = tooltip_placement(
            trigger,
            size_px(120., 40.),
            size_px(300., 200.),
            WINDOW_MARGIN,
            Some(Placement::Right),
        );
        assert_eq!(position.1, Placement::Right);
        assert_eq!(position.0.top(), WINDOW_MARGIN);
        assert_eq!(position.0.left(), trigger.right());
    }
    #[test]
    fn uses_larger_side_when_neither_vertical_side_fits() {
        let position = tooltip_placement(
            bounds(120., 20., 40., 20.),
            size_px(160., 120.),
            size_px(300., 100.),
            WINDOW_MARGIN,
            None,
        );
        assert_eq!(position.1, Placement::Bottom);
        assert_eq!(position.0.top(), WINDOW_MARGIN);
        assert_eq!(position.0.left(), px(60.));
    }
}
