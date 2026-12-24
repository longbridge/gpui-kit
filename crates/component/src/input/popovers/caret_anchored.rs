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
use crate::input::{EditorState, InputHitArea, PrepaintCaretGeometry};
use crate::window_border::window_frame_bounds;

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

/// Whether the text at `position` is in the editor and not behind its gutter.
pub(crate) fn is_text_visible(
    editor: &EditorState,
    geometry: PrepaintCaretGeometry,
    position: Point<Pixels>,
) -> bool {
    let hit = editor.hit_test(position).map(|hit| hit.area);
    geometry.input_bounds().contains(&position) && !matches!(hit, Some(InputHitArea::Gutter { .. }))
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
    let x = anchor
        .x
        .min(room.right() - popup_size.width)
        .max(room.left());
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

/// Like [`fit_popup_origin`] with the sides swapped: the popup goes above the
/// caret's line, and below it only when it does not fit above and there is
/// more room below.
fn fit_popup_origin_above(
    anchor: Point<Pixels>,
    popup_size: Size<Pixels>,
    geometry: PrepaintCaretGeometry,
    room: Bounds<Pixels>,
) -> Point<Pixels> {
    let x = anchor
        .x
        .min(room.right() - popup_size.width)
        .max(room.left());
    let space_below = room.bottom() - anchor.y;
    let space_above = caret_top(geometry) - CARET_GAP - room.top();
    if popup_size.height <= space_above || space_below <= space_above {
        return Point::new(
            x,
            (caret_top(geometry) - CARET_GAP - popup_size.height).max(room.top()),
        );
    }
    Point::new(x, anchor.y)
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
    /// Whether the popup goes above the caret's line rather than below it.
    above: bool,
    /// The text the popup starts at instead of the caret.
    text_offset: Option<usize>,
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
            above: false,
            text_offset: None,
        }
    }

    /// Places the popup above the caret's line, as signature help is, so it
    /// leaves the room below to a completion menu opened beside it.
    pub(crate) fn above(mut self) -> Self {
        self.above = true;
        self
    }

    /// Starts the popup under the text at the byte `offset`, as the start of
    /// the symbol the caret is in, when it is visible on the caret's row.
    pub(crate) fn align_to(mut self, offset: usize) -> Self {
        self.text_offset = Some(offset);
        self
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
        let mut anchor = caret_popup_anchor(geometry);
        // A long symbol may start on a wrapped row above the caret's.
        let caret_middle = caret_top(geometry) + geometry.line_height() / 2.;
        if let Some(bounds) = (self.text_offset)
            .and_then(|offset| editor.read(cx).range_to_bounds(&(offset..offset)))
            .filter(|bounds| bounds.top() <= caret_middle && caret_middle < bounds.bottom())
            // Scrolled away, it may be under what is beside the editor.
            .filter(|bounds| {
                let start = Point::new(bounds.left() + CARET_GAP, caret_middle);
                is_text_visible(editor.read(cx), geometry, start)
            })
        {
            anchor.x = bounds.left() - CARET_GAP;
        }
        let mut content = (self.build)(anchor, window, cx);
        // Shown beyond the window, the popup fits the area around it instead.
        let room = beyond_window_area(window).unwrap_or_else(|| window_frame_bounds(window));
        let size = content.layout_as_root(
            Size {
                width: AvailableSpace::Definite(room.size.width),
                height: AvailableSpace::Definite(room.size.height),
            },
            window,
            cx,
        );
        let origin = if self.above {
            fit_popup_origin_above(anchor, size, geometry, room)
        } else {
            fit_popup_origin(anchor, size, geometry, room)
        };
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
