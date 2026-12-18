//! Caret-anchored popups positioned from the input's current-frame geometry.
//!
//! The input stashes fresh caret geometry in its prepaint
//! ([`PrepaintCaretGeometry`]). Popups live inside `deferred()`, so their
//! prepaint runs after the input's prepaint but before its paint; resolving
//! the anchor there puts the popup at the current frame's caret instead of
//! the previous frame's.

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Point, Size, Style, WeakEntity, Window, px,
};

use crate::beyond_window::beyond_window_area;
use crate::input::{EditorState, PrepaintCaretGeometry};

const CARET_GAP: Pixels = px(4.);

/// Computes the caret-anchored popup origin from fresh prepaint geometry.
///
/// Shared by the completion and code-action menus so both anchor to the
/// same point: just below the caret, nudged left. The result is in window
/// coordinates, matching where the caret itself is painted.
pub(crate) fn caret_popup_anchor(geometry: PrepaintCaretGeometry) -> Point<Pixels> {
    Point::new(
        geometry.cursor_bounds().origin.x - CARET_GAP,
        caret_top(geometry) + geometry.line_height() + CARET_GAP,
    )
}

fn caret_top(geometry: PrepaintCaretGeometry) -> Pixels {
    geometry.cursor_bounds().origin.y + geometry.scroll_offset().y
}

/// Moves a popup that does not fit below the caret in `room` above it, when
/// there is more room there, and one that would cross the right edge of
/// `room` to the left.
fn fit_popup_origin(
    anchor: Point<Pixels>,
    popup_size: Size<Pixels>,
    geometry: PrepaintCaretGeometry,
    room: Bounds<Pixels>,
) -> Point<Pixels> {
    let x = fit_popup_x(anchor.x, popup_size.width, room);
    let space_below = room.bottom() - anchor.y;
    let space_above = caret_top(geometry) - CARET_GAP - room.top();
    if popup_size.height <= space_below || space_above <= space_below {
        return Point::new(x, anchor.y);
    }
    Point::new(
        x,
        (caret_top(geometry) - CARET_GAP - popup_size.height).max(room.top()),
    )
}

/// Shifts a popup starting at `x` left so it ends at the right edge of
/// `room`, without moving it past the left edge.
fn fit_popup_x(x: Pixels, popup_width: Pixels, room: Bounds<Pixels>) -> Pixels {
    x.min(room.right() - popup_width).max(room.left())
}

/// A popup positioned at the caret from the input's current-frame prepaint.
///
/// The content is built in prepaint (not render) from the resolved anchor,
/// so position, hitboxes, accessibility bounds, and width/layout decisions
/// are all consistent with the current frame's caret. Always use inside
/// `deferred()` so the prepaint runs after the input's prepaint.
pub(crate) struct CaretAnchoredPopup {
    editor: WeakEntity<EditorState>,
    build: Box<dyn Fn(Point<Pixels>, &mut Window, &mut App) -> AnyElement>,
    content: Option<AnyElement>,
}

impl CaretAnchoredPopup {
    pub(crate) fn new(
        editor: WeakEntity<EditorState>,
        build: impl Fn(Point<Pixels>, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            editor,
            build: Box::new(build),
            content: None,
        }
    }
}

impl Element for CaretAnchoredPopup {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // The real layout happens in prepaint, once the anchor is resolved.
        let layout_id = window.request_layout(Style::default(), [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let Some(geometry) = editor.read(cx).prepaint_caret_geometry() else {
            return;
        };
        let anchor = caret_popup_anchor(geometry);
        let mut content = (self.build)(anchor, window, cx);
        // Shown beyond the window, the popup fits the area around it instead.
        let room = beyond_window_area(window)
            .unwrap_or_else(|| Bounds::new(Point::default(), window.viewport_size()));
        let size = content.layout_as_root(
            Size {
                width: AvailableSpace::Definite(room.size.width),
                height: AvailableSpace::Definite(room.size.height),
            },
            window,
            cx,
        );
        let origin = fit_popup_origin(anchor, size, geometry, room);
        content.prepaint_at(origin, window, cx);
        self.content = Some(content);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(content) = self.content.as_mut() {
            content.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};

    use super::fit_popup_x;

    #[test]
    fn test_fit_popup_x() {
        let room = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
        // Fits: stays at the caret.
        assert_eq!(fit_popup_x(px(100.), px(200.), room), px(100.));
        // Would cross the right edge: ends at it.
        assert_eq!(fit_popup_x(px(700.), px(200.), room), px(600.));
        // Wider than the room: starts at the left edge.
        assert_eq!(fit_popup_x(px(700.), px(900.), room), px(0.));
    }
}
