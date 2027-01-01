use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui::{
    AnyElement, AnyEntity, App, AppContext as _, Bounds, Context, Element, ElementId, Entity,
    EntityId, EventEmitter, Global, GlobalElementId, Half, Hitbox, HitboxBehavior, Hsla,
    InputEvent as _, InspectorElementId, IntoElement, LayoutId, LineLayout, LongPressEvent,
    MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollDelta, ScrollEvent, ShapedGlyph, ShapedRun, SharedString, Style, Subscription,
    TextLayout, TouchDragEvent, TouchPhase, WeakEntity, Window, WrapBoundary, WrappedLineLayout,
    point, px,
};
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation as _;
use web_time::Instant;

use crate::event::observe_window_frame;
use crate::text_boundary::{line_range_at, word_range_at};
use crate::touch_selection::{
    EdgeDrag, SelectionEdge, TouchHandle, TouchSelectionSnapshot, caret_in_view, caret_line_box,
};
use crate::{AutoScroll, GlobalState};

mod scrolled_out;

use scrolled_out::{KeptParticipant, ScrolledOut, SettledGeometry, SpanEnd};

/// An opaque selection layer identifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextSelectionScopeId(u64);

impl TextSelectionScopeId {
    /// Allocates a process-unique scope identifier.
    ///
    /// Keep the returned identifier for the semantic lifetime of the scope;
    /// do not allocate a new identifier on every frame.
    pub fn new() -> Self {
        static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);
        let value = NEXT_SCOPE_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .expect("text selection scope identifiers exhausted");
        Self(value)
    }

    #[cfg(test)]
    const fn from_raw(value: u64) -> Self {
        Self(value)
    }
}

/// Stable participant-defined identity for virtualized participant content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextSelectionContentKey(u64);

impl TextSelectionContentKey {
    /// Creates a key from a participant-defined stable content identity.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the participant-defined value.
    pub const fn value(self) -> u64 {
        self.0
    }
}

/// A selection endpoint anchored to a participant's content coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSelectionEndpoint {
    entity_id: Option<EntityId>,
    point: Point<Pixels>,
    content_key: Option<TextSelectionContentKey>,
}

impl TextSelectionEndpoint {
    /// Creates an endpoint at a participant-relative content point.
    pub(crate) const fn new(entity_id: Option<EntityId>, point: Point<Pixels>) -> Self {
        Self {
            entity_id,
            point,
            content_key: None,
        }
    }

    /// Sets participant-defined endpoint metadata.
    pub(crate) const fn with_content_key(mut self, content_key: TextSelectionContentKey) -> Self {
        self.content_key = Some(content_key);
        self
    }

    /// Returns the participant which owns this endpoint, when it hit one.
    pub const fn entity_id(&self) -> Option<EntityId> {
        self.entity_id
    }

    /// Returns the participant-relative content point.
    pub const fn content_point(&self) -> Point<Pixels> {
        self.point
    }

    /// Returns participant-defined endpoint metadata captured when it hit a participant.
    pub const fn content_key(&self) -> Option<TextSelectionContentKey> {
        self.content_key
    }
}

/// Window-coordinate anchor and cursor points for painting a selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSelectionWindowPoints {
    anchor: Point<Pixels>,
    cursor: Point<Pixels>,
}

impl TextSelectionWindowPoints {
    /// Returns the stable anchor in window coordinates.
    pub const fn anchor(&self) -> Point<Pixels> {
        self.anchor
    }

    /// Returns the moving cursor in window coordinates.
    pub const fn cursor(&self) -> Point<Pixels> {
        self.cursor
    }
}

/// Participant-relative selection endpoints with an optional rendering projection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSelectionSnapshot {
    anchor: TextSelectionEndpoint,
    cursor: TextSelectionEndpoint,
    is_selecting: bool,
    window_points: Option<TextSelectionWindowPoints>,
    coverage: TextSelectionCoverage,
}

/// How much of one participant participates in a window selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextSelectionCoverage {
    /// Only the interval between this participant's two endpoints is selected.
    #[default]
    Bounded,
    /// The participant is selected from its beginning through its endpoint.
    FromStart,
    /// The participant is selected from its endpoint through its end.
    ToEnd,
    /// The entire participant lies between endpoints in other participants.
    Full,
}

impl TextSelectionSnapshot {
    /// Creates a snapshot from stable participant-relative endpoints.
    pub(crate) const fn new(anchor: TextSelectionEndpoint, cursor: TextSelectionEndpoint) -> Self {
        Self {
            anchor,
            cursor,
            is_selecting: false,
            window_points: None,
            coverage: TextSelectionCoverage::Bounded,
        }
    }

    /// Sets whether the pointer gesture is still active.
    pub(crate) const fn with_selecting(mut self, is_selecting: bool) -> Self {
        self.is_selecting = is_selecting;
        self
    }

    /// Sets the current window-coordinate rendering projection.
    pub(crate) const fn with_window_points(
        mut self,
        window_points: Option<TextSelectionWindowPoints>,
    ) -> Self {
        self.window_points = window_points;
        self
    }

    /// Sets the portion of the receiving participant covered by this selection.
    #[cfg(test)]
    pub(crate) const fn with_coverage(mut self, coverage: TextSelectionCoverage) -> Self {
        self.coverage = coverage;
        self
    }

    /// Returns the stable anchor endpoint.
    pub const fn anchor(&self) -> TextSelectionEndpoint {
        self.anchor
    }

    /// Returns the moving cursor endpoint.
    pub const fn cursor(&self) -> TextSelectionEndpoint {
        self.cursor
    }

    /// Returns whether the pointer gesture is still active.
    pub const fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    /// Returns the window-coordinate endpoints for participants that need them.
    pub const fn window_points(&self) -> Option<TextSelectionWindowPoints> {
        self.window_points
    }

    /// Returns the portion of the receiving participant covered by this selection.
    pub const fn coverage(&self) -> TextSelectionCoverage {
        self.coverage
    }
}

/// Retained element state proving a participant is still in the window.
///
/// A participant reports its geometry from `paint`, which a cached view
/// (`Entity::cached`) skips: GPUI replays the recorded frame instead. The
/// element's retained state is replayed with it, so this marker outlives the
/// frames whose paint never ran, and dies with the frame that drops the
/// element for good.
struct RenderedMarker;

/// Per-frame geometry reported by a [`TextSelectionHandle`] participant.
pub struct TextSelectionRegistration {
    hitbox: Hitbox,
    bounds: Bounds<Pixels>,
    scroll_offset: Point<Pixels>,
    scope: TextSelectionScopeId,
    /// The innermost element marked with
    /// [`crate::ElementExt::contain_text_selection`] around the participant.
    containment: Containment,
    document_order: u64,
    paint_order: bool,
    text_bounds: Vec<Bounds<Pixels>>,
    self_scroll: bool,
    selection_edges: Option<(Bounds<Pixels>, Bounds<Pixels>)>,
    rendered: Option<WeakEntity<RenderedMarker>>,
    /// The reporting element, the same for a list row drawn again after it
    /// scrolled out of view. Set along with `rendered`.
    path: Option<GlobalElementId>,
}

impl TextSelectionRegistration {
    /// Creates a registration with default scope, order, and scroll offset.
    pub fn new(hitbox: Hitbox, bounds: Bounds<Pixels>) -> Self {
        Self {
            hitbox,
            bounds,
            scroll_offset: Point::default(),
            scope: TextSelectionScopeId::default(),
            containment: None,
            document_order: 0,
            paint_order: false,
            text_bounds: Vec::new(),
            self_scroll: false,
            selection_edges: None,
            rendered: None,
            path: None,
        }
    }

    /// Ties this registration to the retained state of the element reporting
    /// it, so that a frame replayed from that element's cached view keeps it.
    ///
    /// Call this from the reporting element's `prepaint` or `paint`. A
    /// registration made outside a drawing element cannot be tied to one and
    /// is swept the first frame it misses, as every registration used to be.
    pub fn with_rendered_element(
        mut self,
        participant: &TextSelectionHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        self.rendered = Some(
            window
                .use_keyed_state(
                    ElementId::NamedInteger(
                        "text-selection-participant".into(),
                        participant.entity_id().as_u64(),
                    ),
                    cx,
                    |_, _| RenderedMarker,
                )
                .downgrade(),
        );
        self.path = Some(
            window.with_global_id("text-selection-participant".into(), |path, _| path.clone()),
        );
        self
    }

    /// Whether the element that reported this registration is still part of
    /// the window, even if it did not paint the frame that just finished.
    fn is_rendered(&self) -> bool {
        self.rendered
            .as_ref()
            .is_some_and(|marker| marker.upgrade().is_some())
    }

    /// Marks a participant that scrolls its own content in response to
    /// [`TextSelectionEvent::AutoScroll`]. Drag auto-scroll then drives it
    /// directly, measured against its own bounds, instead of synthesizing a
    /// wheel event for the nearest scrollable ancestor.
    pub(crate) fn with_self_scroll(mut self, self_scroll: bool) -> Self {
        self.self_scroll = self_scroll;
        self
    }

    /// Sets the participant's content scroll offset.
    pub fn with_scroll_offset(mut self, scroll_offset: Point<Pixels>) -> Self {
        self.scroll_offset = scroll_offset;
        self
    }

    /// Sets the opaque selection scope.
    pub fn with_scope(mut self, scope: TextSelectionScopeId) -> Self {
        self.scope = scope;
        self
    }

    /// Sets the stable logical document order.
    pub fn with_document_order(mut self, document_order: u64) -> Self {
        self.document_order = document_order;
        self
    }

    /// Uses the order the participants registered in during a complete
    /// painted frame, as the TextViews do, instead of a document order. A
    /// cached view keeps that order while only some of its siblings paint
    /// again. Register from `paint` so the order is the paint order.
    pub fn in_paint_order(mut self) -> Self {
        self.paint_order = true;
        self
    }

    /// Sets the glyph-bearing bounds used to reject blank-only gestures.
    pub fn with_text_bounds(mut self, text_bounds: Vec<Bounds<Pixels>>) -> Self {
        self.text_bounds = text_bounds;
        self
    }

    /// Sets where the participant painted the two ends of its selection: the
    /// caret line box before its first selected character and the one after
    /// its last, in window coordinates. The touch handles are drawn there.
    pub fn with_selection_edges(mut self, start: Bounds<Pixels>, end: Bounds<Pixels>) -> Self {
        self.selection_edges = Some((start, end));
        self
    }

    /// Returns the participant hitbox.
    pub fn hitbox(&self) -> &Hitbox {
        &self.hitbox
    }

    /// Returns the participant's window-coordinate bounds.
    pub const fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    /// Returns the participant's content scroll offset.
    pub const fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll_offset
    }

    /// Returns the opaque selection scope.
    pub const fn scope(&self) -> TextSelectionScopeId {
        self.scope
    }

    /// Returns the stable logical document order.
    pub const fn document_order(&self) -> u64 {
        self.document_order
    }

    /// Returns the glyph-bearing bounds used to reject blank-only gestures.
    pub fn text_bounds(&self) -> &[Bounds<Pixels>] {
        &self.text_bounds
    }

    /// Returns the caret line boxes at the participant's selection ends.
    pub const fn selection_edges(&self) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        self.selection_edges
    }
}

/// Laid-out text reported by a plain selection participant during paint.
#[derive(Clone)]
pub struct TextSelectionRun {
    /// Logical order within the containing participant.
    document_order: u64,
    /// The exact text used to produce `layout`.
    text: SharedString,
    /// Laid-out glyph geometry in window coordinates.
    layout: TextLayout,
    /// The run's window-coordinate paint bounds.
    bounds: Bounds<Pixels>,
    /// The boundary a triple-click drag snaps to in this run.
    triple_click: TripleClickSelection,
}

#[derive(Clone, Copy)]
enum TripleClickSelection {
    LogicalLine,
    Paragraph,
    /// A piece of an inline flow: the rows of the line between hard breaks
    /// it is laid out on, across the flow's other pieces on them.
    Rows(crate::text::ParagraphRows),
}

impl TextSelectionRun {
    /// Creates a laid-out text run.
    pub fn new(text: impl Into<SharedString>, layout: TextLayout, bounds: Bounds<Pixels>) -> Self {
        Self {
            document_order: 0,
            text: text.into(),
            layout,
            bounds,
            triple_click: TripleClickSelection::LogicalLine,
        }
    }

    /// Sets the run's logical order within the participant.
    pub const fn with_document_order(mut self, document_order: u64) -> Self {
        self.document_order = document_order;
        self
    }

    /// Uses TextView's triple-click boundary: the line between hard breaks
    /// in the paragraph, or, when this run is one piece of an inline flow,
    /// the rows of the line it is laid out on.
    pub(crate) const fn with_paragraph(mut self, rows: Option<crate::text::ParagraphRows>) -> Self {
        self.triple_click = match rows {
            Some(rows) => TripleClickSelection::Rows(rows),
            None => TripleClickSelection::Paragraph,
        };
        self
    }

    /// Returns the run's logical order within its participant.
    pub const fn document_order(&self) -> u64 {
        self.document_order
    }

    /// Returns the exact text used to produce the layout.
    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Returns the laid-out glyph geometry.
    pub fn layout(&self) -> &TextLayout {
        &self.layout
    }

    /// Returns the run's window-coordinate paint bounds.
    pub const fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }
}

/// Selection projected onto a participant's laid-out text runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextSelectionProjection {
    /// Selected UTF-8 byte ranges paired with the input runs.
    ranges: Vec<Option<Range<usize>>>,
    /// Whether the participant participates in the current selection.
    is_active: bool,
}

impl TextSelectionProjection {
    /// Returns selected UTF-8 byte ranges paired with the input runs.
    pub fn ranges(&self) -> &[Option<Range<usize>>] {
        &self.ranges
    }

    /// Returns whether the participant participates in the selection.
    pub const fn is_active(&self) -> bool {
        self.is_active
    }
}

/// Projects a participant selection snapshot onto laid-out plain-text runs.
///
/// The returned states retain the input order so callers can pair every state
/// with its run. The ranges are always character boundaries; `order` is used
/// only when a participant caches selected text for copying.
fn project_ranges(
    snapshot: Option<TextSelectionSnapshot>,
    runs: &[TextSelectionRun],
) -> TextSelectionProjection {
    let Some(snapshot) = snapshot else {
        return TextSelectionProjection {
            ranges: vec![None; runs.len()],
            is_active: false,
        };
    };
    let Some(window_points) = snapshot.window_points() else {
        return TextSelectionProjection {
            ranges: vec![None; runs.len()],
            is_active: true,
        };
    };

    TextSelectionProjection {
        ranges: runs
            .iter()
            .map(|run| selection_range_for_run(run, window_points.anchor, window_points.cursor))
            .collect(),
        is_active: true,
    }
}

fn selection_range_for_run(
    run: &TextSelectionRun,
    selection_start: Point<Pixels>,
    selection_end: Point<Pixels>,
) -> Option<Range<usize>> {
    if run.text.len() != run.layout.len() || run.text.is_empty() {
        return None;
    }

    let lines = run.layout.line_layouts();
    project_selection_lines(
        &run.text,
        SelectionLayout {
            lines: &lines,
            len: run.layout.len(),
            origin: run.layout.bounds().origin,
            line_height: run.layout.line_height(),
            selection_bounds: None,
        },
        selection_start,
        selection_end,
    )
}

/// Borrowed layout geometry for projecting a drag selection without repeating
/// per-character `position_for_index` scans.
pub(crate) struct SelectionLayout<'a> {
    pub(crate) lines: &'a [Arc<WrappedLineLayout>],
    pub(crate) len: usize,
    pub(crate) origin: Point<Pixels>,
    pub(crate) line_height: Pixels,
    pub(crate) selection_bounds: Option<Bounds<Pixels>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RowSelection {
    None,
    All,
    Range {
        min_x: Option<Pixels>,
        max_x: Option<Pixels>,
    },
}

fn classify_row(
    row_y: Pixels,
    row_height: Pixels,
    selection_start: Point<Pixels>,
    selection_end: Point<Pixels>,
) -> RowSelection {
    let top = selection_start.y.min(selection_end.y);
    let bottom = selection_start.y.max(selection_end.y);
    if row_y + row_height <= top || row_y > bottom {
        return RowSelection::None;
    }

    let point_in_line = |point: Point<Pixels>| point.y >= row_y && point.y < row_y + row_height;
    if point_in_line(selection_start) && point_in_line(selection_end) {
        return RowSelection::Range {
            min_x: Some(selection_start.x.min(selection_end.x)),
            max_x: Some(selection_start.x.max(selection_end.x)),
        };
    }

    let (top_point, bottom_point) = if selection_start.y < selection_end.y {
        (selection_start, selection_end)
    } else {
        (selection_end, selection_start)
    };
    if point_in_line(top_point) {
        RowSelection::Range {
            min_x: Some(top_point.x),
            max_x: None,
        }
    } else if point_in_line(bottom_point) {
        RowSelection::Range {
            min_x: None,
            max_x: Some(bottom_point.x),
        }
    } else {
        RowSelection::All
    }
}

fn x_in_row_selection(x: Pixels, min_x: Option<Pixels>, max_x: Option<Pixels>) -> bool {
    min_x.is_none_or(|min| x >= min) && max_x.is_none_or(|max| x <= max)
}

fn extend_selection(selection: &mut Option<Range<usize>>, start: usize, end: usize) {
    if start >= end {
        return;
    }
    match selection {
        Some(range) => {
            range.start = range.start.min(start);
            range.end = range.end.max(end);
        }
        None => *selection = Some(start..end),
    }
}

fn intersecting_row_range(
    line_origin_y: Pixels,
    line_height: Pixels,
    row_count: usize,
    band_top: Pixels,
    band_bottom: Pixels,
) -> (usize, usize) {
    let mut first = (((band_top - line_origin_y) / line_height).floor() as isize)
        .clamp(0, row_count as isize) as usize;
    while first > 0 && line_origin_y + (first - 1) as f32 * line_height + line_height > band_top {
        first -= 1;
    }
    while first < row_count && line_origin_y + first as f32 * line_height + line_height <= band_top
    {
        first += 1;
    }

    let mut last_excl = (((band_bottom - line_origin_y) / line_height).floor() as isize + 1)
        .clamp(0, row_count as isize) as usize;
    while last_excl < row_count && line_origin_y + last_excl as f32 * line_height <= band_bottom {
        last_excl += 1;
    }
    while last_excl > first && line_origin_y + (last_excl - 1) as f32 * line_height > band_bottom {
        last_excl -= 1;
    }

    (first, last_excl)
}

fn boundary_glyph(unwrapped: &LineLayout, boundary: WrapBoundary) -> Option<&ShapedGlyph> {
    unwrapped
        .runs
        .get(boundary.run_ix)?
        .glyphs
        .get(boundary.glyph_ix)
}

fn first_glyph_x(unwrapped: &LineLayout) -> Pixels {
    unwrapped
        .runs
        .iter()
        .find_map(|run| run.glyphs.first())
        .map_or(unwrapped.width, |glyph| glyph.position.x)
}

fn last_glyph_in_row(
    unwrapped: &LineLayout,
    start: Option<WrapBoundary>,
    end: Option<WrapBoundary>,
) -> Option<&ShapedGlyph> {
    let (start_run_ix, start_glyph_ix) = start.map_or((0, 0), |b| (b.run_ix, b.glyph_ix));
    let (mut run_ix, glyph_ix) = end.map_or((unwrapped.runs.len(), 0), |b| (b.run_ix, b.glyph_ix));

    if glyph_ix > 0 {
        let prev_glyph_ix = glyph_ix - 1;
        if (run_ix, prev_glyph_ix) < (start_run_ix, start_glyph_ix) {
            return None;
        }
        return unwrapped.runs.get(run_ix)?.glyphs.get(prev_glyph_ix);
    }

    while run_ix > start_run_ix {
        run_ix -= 1;
        let run = unwrapped.runs.get(run_ix)?;
        if let Some(last_glyph_ix) = run.glyphs.len().checked_sub(1) {
            if (run_ix, last_glyph_ix) < (start_run_ix, start_glyph_ix) {
                return None;
            }
            return run.glyphs.get(last_glyph_ix);
        }
    }
    None
}

#[derive(Clone, Copy)]
struct RowGlyphCursor<'a> {
    runs: &'a [ShapedRun],
    run_ix: usize,
    glyph_ix: usize,
    end_run_ix: usize,
    end_glyph_ix: usize,
    row_end_x: Pixels,
}

impl<'a> RowGlyphCursor<'a> {
    fn new(
        unwrapped: &'a LineLayout,
        start: Option<WrapBoundary>,
        end: Option<WrapBoundary>,
        row_end_x: Pixels,
    ) -> Self {
        let (run_ix, glyph_ix) = start.map_or((0, 0), |b| (b.run_ix, b.glyph_ix));
        let (end_run_ix, end_glyph_ix) =
            end.map_or((unwrapped.runs.len(), 0), |b| (b.run_ix, b.glyph_ix));
        let mut cursor = Self {
            runs: &unwrapped.runs,
            run_ix,
            glyph_ix,
            end_run_ix,
            end_glyph_ix,
            row_end_x,
        };
        cursor.skip_empty_runs();
        cursor
    }

    fn skip_empty_runs(&mut self) {
        while self.run_ix < self.end_run_ix {
            let Some(run) = self.runs.get(self.run_ix) else {
                self.run_ix = self.end_run_ix;
                self.glyph_ix = self.end_glyph_ix;
                return;
            };
            if self.glyph_ix < run.glyphs.len() {
                return;
            }
            self.run_ix += 1;
            self.glyph_ix = 0;
        }
    }

    fn peek(&self) -> Option<&'a ShapedGlyph> {
        if self.run_ix > self.end_run_ix
            || (self.run_ix == self.end_run_ix && self.glyph_ix >= self.end_glyph_ix)
        {
            return None;
        }
        self.runs.get(self.run_ix)?.glyphs.get(self.glyph_ix)
    }

    fn bump(&mut self) {
        self.glyph_ix += 1;
        if self.run_ix < self.end_run_ix && self.glyph_ix >= self.runs[self.run_ix].glyphs.len() {
            self.run_ix += 1;
            self.glyph_ix = 0;
            self.skip_empty_runs();
        }
    }

    fn x_for_index(&mut self, target: usize) -> Pixels {
        while let Some(glyph) = self.peek() {
            if glyph.index >= target {
                return glyph.position.x;
            }
            self.bump();
        }
        self.row_end_x
    }
}

fn cursor_is_monotonic(
    mut cursor: RowGlyphCursor<'_>,
    row_start_local: usize,
    row_end_local: usize,
) -> bool {
    let mut prev = row_start_local;
    while let Some(glyph) = cursor.peek() {
        if glyph.index < prev || glyph.index > row_end_local {
            return false;
        }
        prev = glyph.index;
        cursor.bump();
    }
    true
}

struct RowGeometry<'a> {
    text: &'a str,
    line_start: usize,
    line_len: usize,
    clamped_line_end: usize,
    unwrapped: &'a LineLayout,
    start: Option<WrapBoundary>,
    end: Option<WrapBoundary>,
    is_last_row: bool,
    has_newline: bool,
    origin_x: Pixels,
    line_height: Pixels,
}

impl<'a> RowGeometry<'a> {
    fn start_local(&self) -> usize {
        self.start
            .and_then(|b| boundary_glyph(self.unwrapped, b))
            .map_or(0, |g| g.index)
    }

    fn end_local(&self) -> usize {
        self.end
            .and_then(|b| boundary_glyph(self.unwrapped, b))
            .map_or(self.line_len, |g| g.index)
    }

    fn start_x(&self) -> Pixels {
        match self.start {
            Some(b) => boundary_glyph(self.unwrapped, b).map_or(Pixels::ZERO, |g| g.position.x),
            None => first_glyph_x(self.unwrapped),
        }
    }

    fn end_x(&self) -> Pixels {
        self.end
            .and_then(|b| boundary_glyph(self.unwrapped, b))
            .map_or(self.unwrapped.width, |g| g.position.x)
    }

    fn cursor(&self, row_end_x: Pixels) -> RowGlyphCursor<'a> {
        RowGlyphCursor::new(self.unwrapped, self.start, self.end, row_end_x)
    }

    fn extend_visual_glyph(&self, glyph: &ShapedGlyph, selection: &mut Option<Range<usize>>) {
        let byte_start = self.line_start + glyph.index;
        if byte_start < self.clamped_line_end && self.text.is_char_boundary(byte_start) {
            let cluster_len = self.text[byte_start..self.clamped_line_end]
                .graphemes(true)
                .next()
                .map_or(0, str::len);
            extend_selection(selection, byte_start, byte_start + cluster_len);
        }
    }

    fn project_all(&self, selection: &mut Option<Range<usize>>) {
        let row_start_local = self.start_local();
        let row_end_local = self.end_local();
        let row_end_x = self.end_x();
        let cursor = self.cursor(row_end_x);
        let first_glyph = cursor.peek();
        let last_glyph = last_glyph_in_row(self.unwrapped, self.start, self.end);

        let monotonic_bounds = row_start_local <= row_end_local
            && first_glyph.is_none_or(|g| g.index >= row_start_local && g.index <= row_end_local)
            && last_glyph.is_none_or(|g| g.index >= row_start_local && g.index <= row_end_local);

        if monotonic_bounds {
            let start_byte = (self.line_start + row_start_local).min(self.clamped_line_end);
            let end_byte = if self.is_last_row && self.has_newline {
                self.line_start + self.line_len + 1
            } else {
                (self.line_start + row_end_local).min(self.clamped_line_end)
            };
            extend_selection(selection, start_byte, end_byte);
        } else {
            let mut cursor = cursor;
            while let Some(glyph) = cursor.peek() {
                cursor.bump();
                self.extend_visual_glyph(glyph, selection);
            }
            if self.is_last_row && self.has_newline {
                extend_selection(
                    selection,
                    self.line_start + self.line_len,
                    self.line_start + self.line_len + 1,
                );
            }
        }
    }

    fn project_range(
        &self,
        min_x: Option<Pixels>,
        max_x: Option<Pixels>,
        selection: &mut Option<Range<usize>>,
    ) {
        let row_start_local = self.start_local();
        let row_end_local = self.end_local();
        let row_start_x = self.start_x();
        let row_end_x = self.end_x();
        let mut cursor = self.cursor(row_end_x);

        let row_start_byte = self.line_start + row_start_local;
        let row_end_byte = self.line_start + row_end_local;
        let is_monotonic = row_start_local <= row_end_local
            && row_end_byte <= self.clamped_line_end
            && self.text.is_char_boundary(row_start_byte)
            && self.text.is_char_boundary(row_end_byte)
            && cursor_is_monotonic(cursor, row_start_local, row_end_local);

        if is_monotonic {
            let row_text = &self.text[row_start_byte..row_end_byte];
            let mut cur_x = cursor.x_for_index(row_start_local);
            for (rel_offset, ch) in row_text.char_indices() {
                let local_offset = row_start_local + rel_offset;
                let local_next = local_offset + ch.len_utf8();
                let x0 = cur_x;
                let x1 = cursor.x_for_index(local_next);
                cur_x = x1;

                let pos_x = self.origin_x + (x0 - row_start_x);
                let next_x = self.origin_x + (x1 - row_start_x);
                let center_x = pos_x + (next_x - pos_x).half();
                if x_in_row_selection(center_x, min_x, max_x) {
                    extend_selection(
                        selection,
                        self.line_start + local_offset,
                        self.line_start + local_next,
                    );
                }
            }
        } else {
            while let Some(glyph) = cursor.peek() {
                cursor.bump();
                let next_x = cursor.peek().map_or(row_end_x, |next| next.position.x);
                let pos_x = self.origin_x + (glyph.position.x - row_start_x);
                let end_x = self.origin_x + (next_x - row_start_x);
                let center_x = pos_x + (end_x - pos_x).half();
                if x_in_row_selection(center_x, min_x, max_x) {
                    self.extend_visual_glyph(glyph, selection);
                }
            }
        }

        if self.is_last_row && self.has_newline {
            let newline_x = self.origin_x + (row_end_x - row_start_x);
            let center_x = newline_x + self.line_height.half().half();
            if x_in_row_selection(center_x, min_x, max_x) {
                extend_selection(
                    selection,
                    self.line_start + self.line_len,
                    self.line_start + self.line_len + 1,
                );
            }
        }
    }
}

/// Project a drag selection onto laid-out wrapped lines.
///
/// Walks `WrappedLineLayout` rows instead of calling `position_for_index` for
/// every character: lines and rows outside the vertical selection band are
/// skipped, rows strictly inside the band are absorbed in O(1), and only the
/// one or two rows holding the drag endpoints sweep their own glyphs.
pub(crate) fn project_selection_lines(
    text: &str,
    layout: SelectionLayout<'_>,
    selection_start: Point<Pixels>,
    selection_end: Point<Pixels>,
) -> Option<Range<usize>> {
    if text.is_empty() || layout.lines.is_empty() {
        return None;
    }

    let (rows_top, rows_bottom) = match layout.selection_bounds {
        Some(bounds) => (bounds.top(), bounds.bottom()),
        None => rows_extent_for_lines(
            layout.lines,
            layout.origin.y,
            layout.line_height,
            layout.line_height,
        ),
    };
    let band_top = selection_start.y.min(selection_end.y);
    let band_bottom = selection_start.y.max(selection_end.y);
    if rows_bottom <= band_top || rows_top > band_bottom {
        return None;
    }
    if band_top < rows_top && band_bottom >= rows_bottom && layout.len >= text.len() {
        return Some(0..text.len());
    }

    let fixed_row_selection = layout.selection_bounds.map(|bounds| {
        classify_row(
            bounds.top(),
            bounds.size.height,
            selection_start,
            selection_end,
        )
    });
    if fixed_row_selection == Some(RowSelection::None) {
        return None;
    }

    let mut selection: Option<Range<usize>> = None;
    let mut line_origin_y = layout.origin.y;
    let mut line_start = 0usize;

    for (line_ix, line) in layout.lines.iter().enumerate() {
        if line_start >= text.len() {
            break;
        }
        let line_len = line.len();
        let line_end = line_start + line_len;
        let clamped_line_end = line_end.min(text.len());
        let has_newline = line_ix + 1 < layout.lines.len()
            && line_end < text.len()
            && text.as_bytes()[line_end] == b'\n';
        let line_end_with_newline = if has_newline {
            line_end + 1
        } else {
            clamped_line_end
        };
        let row_count = line.wrap_boundaries.len() + 1;
        let line_total_height = line.size(layout.line_height).height;
        let make_row = |row_ix: usize| RowGeometry {
            text,
            line_start,
            line_len,
            clamped_line_end,
            unwrapped: &line.unwrapped_layout,
            start: row_ix.checked_sub(1).map(|prev| line.wrap_boundaries[prev]),
            end: line.wrap_boundaries.get(row_ix).copied(),
            is_last_row: row_ix + 1 == row_count,
            has_newline,
            origin_x: layout.origin.x,
            line_height: layout.line_height,
        };

        if let Some(fixed) = fixed_row_selection {
            match fixed {
                RowSelection::None => break,
                RowSelection::All => {
                    extend_selection(&mut selection, line_start, line_end_with_newline);
                }
                RowSelection::Range { min_x, max_x } => {
                    for row_ix in 0..row_count {
                        make_row(row_ix).project_range(min_x, max_x, &mut selection);
                    }
                }
            }
            line_origin_y += line_total_height;
            line_start = line_end + 1;
            continue;
        }

        let (first_row, last_row_excl) = if layout.line_height > Pixels::ZERO {
            let last_row_y = line_origin_y + line.wrap_boundaries.len() as f32 * layout.line_height;
            let last_row_bottom = last_row_y + layout.line_height;
            if last_row_bottom <= band_top {
                line_origin_y += line_total_height;
                line_start = line_end + 1;
                continue;
            }
            if line_origin_y > band_bottom {
                break;
            }
            if band_top < line_origin_y && band_bottom >= last_row_bottom {
                extend_selection(&mut selection, line_start, line_end_with_newline);
                line_origin_y += line_total_height;
                line_start = line_end + 1;
                continue;
            }
            intersecting_row_range(
                line_origin_y,
                layout.line_height,
                row_count,
                band_top,
                band_bottom,
            )
        } else {
            (0, row_count)
        };

        for row_ix in first_row..last_row_excl {
            let row_y = line_origin_y + row_ix as f32 * layout.line_height;
            match classify_row(row_y, layout.line_height, selection_start, selection_end) {
                RowSelection::None => {}
                RowSelection::All => make_row(row_ix).project_all(&mut selection),
                RowSelection::Range { min_x, max_x } => {
                    make_row(row_ix).project_range(min_x, max_x, &mut selection);
                }
            }
        }

        line_origin_y += line_total_height;
        line_start = line_end + 1;
    }

    selection
}

/// The top of the first laid-out row of `lines` and the bottom of its last one,
/// each row `row_height` tall while rows advance by `layout_line_height`.
pub(crate) fn rows_extent_for_lines(
    lines: &[Arc<WrappedLineLayout>],
    top: Pixels,
    layout_line_height: Pixels,
    row_height: Pixels,
) -> (Pixels, Pixels) {
    let mut last_line_top = top;
    for line in lines.iter().take(lines.len().saturating_sub(1)) {
        last_line_top += line.size(layout_line_height).height;
    }
    let last_row_top = lines.last().map_or(top, |line| {
        last_line_top + line.wrap_boundaries.len() as f32 * layout_line_height
    });
    (top, last_row_top + row_height)
}

/// The top of the first laid-out row of `text_layout` and the bottom of its
/// last one, each row `line_height` tall as a selection band test sees it.
///
/// Both ends are accumulated the way [`TextLayout::position_for_index`] places
/// rows, so comparisons against them agree with a per-character walk to the
/// bit. The last laid-out row may hold no character such a walk tests (a
/// trailing empty line, or a row whose only character is placed at the end of
/// the row before it); callers treat the extent as covering, never as exact.
#[cfg(test)]
pub(crate) fn text_rows_extent(text_layout: &TextLayout, line_height: Pixels) -> (Pixels, Pixels) {
    let lines = text_layout.line_layouts();
    rows_extent_for_lines(
        &lines,
        text_layout.bounds().top(),
        text_layout.line_height(),
        line_height,
    )
}

/// The carets at the two ends of what `click_count` clicks at `position`
/// select: the word under it for two, its line or paragraph for three. A
/// click beside the text, as past a line's end, in a block's padding or
/// between paragraphs, selects the nearest word or line, as a browser does.
fn carets_for_multi_click(
    runs: &[TextSelectionRun],
    position: Point<Pixels>,
    click_count: usize,
) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    let distance = |run: &&TextSelectionRun| {
        let gap = |at: Pixels, from: Pixels, to: Pixels| {
            f32::from((from - at).max(at - to).max(Pixels::ZERO))
        };
        let bounds = run.bounds;
        (
            gap(position.y, bounds.top(), bounds.bottom()),
            gap(position.x, bounds.left(), bounds.right()),
        )
    };
    let run = runs
        .iter()
        .find(|run| run.bounds.contains(&position))
        .or_else(|| {
            runs.iter().min_by(|a, b| {
                distance(a)
                    .partial_cmp(&distance(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        })?;
    if run.text.len() != run.layout.len() {
        return None;
    }
    let bounds = run.bounds;
    let inside = point(
        position.x.clamp(bounds.left(), bounds.right()),
        position.y.clamp(bounds.top(), bounds.bottom() - px(1.)),
    );
    let offset = match run.layout.index_for_position(inside) {
        Ok(offset) if inside == position => offset,
        Ok(offset) | Err(offset) => crate::text_boundary::offset_beside_text(&run.text, offset),
    };
    unit_carets(run, offset, click_count)
}

/// The carets at the two ends of the word (`click_count` 2) or the run's
/// triple-click boundary (3 or more) at the byte `offset` of `run`.
fn unit_carets(
    run: &TextSelectionRun,
    offset: usize,
    click_count: usize,
) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    let range = match click_count {
        2 => word_range_at(&run.text, offset)?,
        3.. => match run.triple_click {
            TripleClickSelection::LogicalLine => line_range_at(&run.text, offset),
            // The line between hard line breaks: all of a paragraph
            // without them.
            TripleClickSelection::Paragraph => line_range_at(&run.text, offset),
            // From the start of the line's first row to the end of its last.
            TripleClickSelection::Rows(rows) => {
                let bounds = rows.bounds;
                return Some((
                    caret_line_box(bounds.origin, rows.first_row_height),
                    caret_line_box(
                        point(bounds.right(), bounds.bottom() - rows.last_row_height),
                        rows.last_row_height,
                    ),
                ));
            }
        },
        _ => return None,
    };
    if range.is_empty() {
        return None;
    }
    let line_height = run.layout.line_height();
    Some((
        caret_line_box(run.layout.position_for_index(range.start)?, line_height),
        caret_line_box(run.layout.position_for_index(range.end)?, line_height),
    ))
}

type FocusCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type ClearHandler = Rc<dyn Fn(&mut App)>;
type CopyCallback = Rc<dyn Fn(&mut App) -> String>;
type ContentKeyResolver = Rc<dyn Fn(Point<Pixels>, &App) -> Option<TextSelectionContentKey>>;

/// The document a participant that copies through its own callback reads.
#[derive(Clone)]
struct ParticipantContent {
    /// What has to stay alive for the callback to work.
    owner: Rc<dyn Fn(&App) -> Option<AnyEntity>>,
    text: Rc<dyn Fn(&App) -> SharedString>,
}

/// Notifications emitted by a text-selection participant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextSelectionEvent {
    /// The participant's window-selection projection changed.
    SelectionChanged(Option<TextSelectionSnapshot>),
    /// The active drag requests vertical auto-scroll, or `None` to stop.
    AutoScroll(Option<Pixels>),
    /// Window selection cleared the participant's participant-local state.
    Cleared,
    /// The touch selection the participant takes part in changed: it
    /// appeared, its ends moved, a handle drag began or ended, or it went
    /// away. The participant paints the handles and lays their hitboxes out
    /// from the ends it painted last frame, so it renders once more.
    TouchSelectionChanged,
}

struct CopyItem {
    document_order: u64,
    callback: Option<CopyCallback>,
    fallback: String,
}

fn resolve_copy_items(mut items: Vec<CopyItem>, cx: &mut App) -> String {
    items.sort_by_key(|item| item.document_order);
    items
        .into_iter()
        .map(|item| {
            item.callback
                .map(|callback| callback(cx))
                .unwrap_or(item.fallback)
        })
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn dispatch_clear_handlers(handlers: Vec<ClearHandler>, cx: &mut App) {
    for handler in handlers {
        handler(cx);
    }
}

fn clear_departed_participants(
    participants: Vec<Entity<SelectableTextState>>,
    cx: &mut App,
) -> Vec<ClearHandler> {
    participants
        .into_iter()
        .filter_map(|participant| {
            participant
                .read(cx)
                .has_selection_to_clear()
                .then(|| participant.update(cx, |state, cx| state.clear_state(cx)))
                .flatten()
        })
        .collect()
}

struct SelectableTextState {
    fallback_copy_text: String,
    window_selection: RefCell<Option<WeakEntity<WindowSelectionState>>>,
    /// The selected text as the participant last painted it. Painting
    /// projects it, which is not a change of the participant.
    projected_copy_text: RefCell<Option<String>>,
    /// The participant's text as it last painted it, for hit testing.
    runs: RefCell<Vec<TextSelectionRun>>,
    local_selection: bool,
    snapshot: Option<TextSelectionSnapshot>,
    on_focus: Option<FocusCallback>,
    clear: Option<ClearHandler>,
    copy: Option<CopyCallback>,
    content: Option<ParticipantContent>,
    content_key_resolver: Option<ContentKeyResolver>,
}

impl EventEmitter<TextSelectionEvent> for SelectableTextState {}

impl SelectableTextState {
    fn new(fallback_copy_text: impl Into<String>) -> Self {
        Self {
            fallback_copy_text: fallback_copy_text.into(),
            window_selection: RefCell::new(None),
            projected_copy_text: RefCell::new(None),
            runs: RefCell::new(Vec::new()),
            local_selection: false,
            snapshot: None,
            on_focus: None,
            clear: None,
            copy: None,
            content: None,
            content_key_resolver: None,
        }
    }

    /// The current geometry selection snapshot for this participant.
    fn snapshot(&self) -> Option<TextSelectionSnapshot> {
        self.snapshot
    }

    /// Sets the text copied by this participant when it participates in selection.
    fn set_fallback_copy_text(&mut self, text: impl Into<String>) {
        self.fallback_copy_text = text.into();
        *self.projected_copy_text.get_mut() = None;
    }

    /// Marks participant-local selection (for example select-all) as active.
    fn set_local_selection(&mut self, active: bool) {
        self.local_selection = active;
    }

    /// Projects this participant's current snapshot onto plain-text runs and caches
    /// their selected substrings for the window selection query.
    ///
    /// Call this once per painted run. A snapshot change or
    /// Clearing window selection invalidates the cache immediately, so copy
    /// never returns text from a previous projection while waiting to repaint.
    fn update_runs(&self, runs: &[TextSelectionRun]) -> TextSelectionProjection {
        *self.runs.borrow_mut() = runs.to_vec();
        let states = project_ranges(self.snapshot, runs);
        *self.projected_copy_text.borrow_mut() = Some(Self::selected_run_text(runs, &states));
        states
    }

    fn selected_run_text(runs: &[TextSelectionRun], states: &TextSelectionProjection) -> String {
        let mut selected_runs = runs
            .iter()
            .zip(states.ranges())
            .enumerate()
            .filter_map(|(index, (run, state))| {
                state.as_ref().map(|range| {
                    debug_assert!(run.text.is_char_boundary(range.start));
                    debug_assert!(run.text.is_char_boundary(range.end));
                    (
                        run.document_order,
                        index,
                        run.text[range.clone()].to_string(),
                    )
                })
            })
            .collect::<Vec<_>>();
        selected_runs.sort_by_key(|(order, index, _)| (*order, *index));
        selected_runs.into_iter().map(|(_, _, text)| text).collect()
    }

    /// Whether `other` was painted with the text this participant was.
    fn has_same_text(&self, other: &Self, cx: &App) -> bool {
        match (&self.content, &other.content) {
            (Some(content), Some(other)) => (content.text)(cx) == (other.text)(cx),
            (None, None) => {
                let (runs, other) = (self.runs.borrow(), other.runs.borrow());
                runs.iter()
                    .map(TextSelectionRun::text)
                    .eq(other.iter().map(TextSelectionRun::text))
            }
            _ => false,
        }
    }

    /// Installs the callback which focuses the participant when a drag begins in it.
    fn set_focus_handler(&mut self, callback: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_focus = Some(Rc::new(callback));
    }

    fn clear_with(&mut self, callback: impl Fn(&mut App) + 'static) {
        self.clear = Some(Rc::new(callback));
    }

    /// Installs a participant-specific copy projection.
    fn copy_with(&mut self, callback: impl Fn(&mut App) -> String + 'static) {
        self.copy = Some(Rc::new(callback));
    }

    /// Installs a participant-specific lookup for stable virtualized content keys.
    fn resolve_content_key_with(
        &mut self,
        callback: impl Fn(Point<Pixels>, &App) -> Option<TextSelectionContentKey> + 'static,
    ) {
        self.content_key_resolver = Some(Rc::new(callback));
    }

    fn set_snapshot_quietly(&mut self, snapshot: Option<TextSelectionSnapshot>) -> bool {
        if self.snapshot == snapshot {
            return false;
        }
        self.snapshot = snapshot;
        *self.projected_copy_text.get_mut() = None;
        true
    }

    fn set_snapshot(&mut self, snapshot: Option<TextSelectionSnapshot>, cx: &mut Context<Self>) {
        if self.set_snapshot_quietly(snapshot) {
            cx.emit(TextSelectionEvent::SelectionChanged(snapshot));
        }
    }

    /// Whether clearing the participant would change anything: it is part
    /// of the window selection, or selected on its own.
    fn has_selection_to_clear(&self) -> bool {
        self.snapshot.is_some() || self.local_selection
    }

    fn clear_state(&mut self, cx: &mut Context<Self>) -> Option<ClearHandler> {
        self.snapshot = None;
        *self.projected_copy_text.get_mut() = None;
        self.local_selection = false;
        cx.emit(TextSelectionEvent::Cleared);
        cx.emit(TextSelectionEvent::SelectionChanged(None));
        self.clear.clone()
    }

    fn set_auto_scroll(&self, delta: Option<Pixels>, cx: &mut Context<Self>) {
        cx.emit(TextSelectionEvent::AutoScroll(delta));
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(callback) = self.on_focus.clone() {
            window.defer(cx, move |window, cx| callback(window, cx));
        }
    }

    fn copy_item(&self, document_order: u64) -> Option<CopyItem> {
        (self.snapshot.is_some() || self.local_selection).then(|| CopyItem {
            document_order,
            callback: self.copy.clone(),
            fallback: self
                .projected_copy_text
                .borrow()
                .clone()
                .unwrap_or_else(|| self.fallback_copy_text.clone()),
        })
    }

    /// [`Self::copy_item`] for a participant scrolled out of view, which does
    /// not paint again to project a changed selection.
    fn scrolled_out_copy_item(&self, document_order: u64) -> Option<CopyItem> {
        let mut item = self.copy_item(document_order)?;
        if item.callback.is_none() {
            let runs = self.runs.borrow();
            item.fallback = Self::selected_run_text(&runs, &project_ranges(self.snapshot, &runs));
        }
        Some(item)
    }
}

/// The touch handles a participant laid out for a frame, with their hitboxes.
#[derive(Default)]
pub struct TouchHandleLayout {
    hitboxes: Vec<(SelectionEdge, Hitbox)>,
}

/// A stable, participant-neutral handle for text that participates in window selection.
#[derive(Clone)]
pub struct TextSelectionHandle(Entity<SelectableTextState>);

impl TextSelectionHandle {
    /// Creates a selection participant handle with fallback text for copying.
    pub fn new(fallback_copy_text: impl Into<String>, cx: &mut App) -> Self {
        Self(cx.new(|_| SelectableTextState::new(fallback_copy_text)))
    }

    /// Returns this participant's stable identity.
    pub fn entity_id(&self) -> EntityId {
        self.0.entity_id()
    }

    /// Returns the current geometry selection snapshot for this participant.
    pub fn snapshot(&self, cx: &App) -> Option<TextSelectionSnapshot> {
        self.0.read(cx).snapshot()
    }

    /// Records the anchor cell during prepaint, before any participant paints.
    pub(crate) fn record_table_cell(&self, bounds: Bounds<Pixels>, cx: &App) {
        let Some(state) = self.window_selection(cx) else {
            return;
        };
        let state = state.read(cx);
        if state.touch_select_all {
            return;
        }
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        if snapshot.anchor().entity_id() == Some(self.entity_id())
            && snapshot
                .window_points()
                .is_some_and(|points| bounds.contains(&points.anchor()))
        {
            state
                .table_cell_anchor
                .set(Some((snapshot.anchor(), bounds)));
        }
    }

    /// The current gesture's anchor cell, shared only by participants in its window.
    pub(crate) fn table_cell_selection(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let state = self.window_selection(cx)?;
        let state = state.read(cx);
        if state.touch_select_all {
            return None;
        }
        let (anchor, bounds) = state.table_cell_anchor.get()?;
        (self.snapshot(cx)?.anchor() == anchor).then_some(bounds)
    }

    /// Retires an anchor projection when its participant replaces its content.
    pub(crate) fn clear_table_cell_selection(&self, cx: &App) {
        if let Some(state) = self.window_selection(cx) {
            let state = state.read(cx);
            if state
                .table_cell_anchor
                .get()
                .is_some_and(|(endpoint, _)| endpoint.entity_id() == Some(self.entity_id()))
            {
                state.table_cell_anchor.set(None);
            }
        }
    }

    /// Forgets where a double or triple click was in the content that its
    /// participant replaces.
    pub(crate) fn clear_unit_keys(&self, cx: &App) {
        if let Some(state) = self.window_selection(cx) {
            let state = state.read(cx);
            let unit = state.unit.as_ref();
            if unit.is_some_and(|unit| unit.start.entity_id() == Some(self.entity_id())) {
                state.unit_keys.take();
            }
        }
    }

    fn window_selection(&self, cx: &App) -> Option<Entity<WindowSelectionState>> {
        self.0
            .read(cx)
            .window_selection
            .borrow()
            .as_ref()?
            .upgrade()
    }

    /// Sets the fallback text copied while this participant participates.
    pub fn set_fallback_copy_text(&self, text: impl Into<String>, cx: &mut App) {
        self.0
            .update(cx, |state, _| state.set_fallback_copy_text(text));
    }

    /// Marks participant-local selection, such as select-all, as active.
    pub fn set_local_selection(&self, active: bool, cx: &mut App) {
        self.0
            .update(cx, |state, _| state.set_local_selection(active));
    }

    /// Returns whether participant-local selection is active.
    pub fn has_local_selection(&self, cx: &App) -> bool {
        self.0.read(cx).local_selection
    }

    /// Registers this participant and its geometry for the current frame.
    pub fn register(
        &self,
        mut registration: TextSelectionRegistration,
        window: &mut Window,
        cx: &mut App,
    ) {
        let window_id = window.window_handle().window_id();
        if let Some(scope) = current_text_selection_scope(window_id, cx) {
            registration.scope = scope;
        }
        registration.containment = current_text_selection_containment(window_id, cx);
        let Some(state) = WindowSelectionState::existing(window, cx) else {
            return;
        };
        *self.0.read(cx).window_selection.borrow_mut() = Some(state.downgrade());
        state.read(cx).register_quietly(self, registration);
        let snapshot = state.read(cx).participant_snapshot(self.entity_id());
        if self.snapshot(cx) != snapshot {
            // Plain text projects its runs immediately after registering.
            // Rich text may already have painted, so notify after the frame
            // as well, when another draw can actually be scheduled.
            self.0.update(cx, |participant, _| {
                participant.set_snapshot_quietly(snapshot);
            });
            state
                .read(cx)
                .draw_changed
                .borrow_mut()
                .insert(self.entity_id(), self.downgrade());
        }
        schedule_selection_frame(&state, window, cx);
    }

    /// Projects the current snapshot onto plain-text runs and caches their copy text.
    pub fn update_runs(&self, runs: &[TextSelectionRun], cx: &mut App) -> TextSelectionProjection {
        self.0.read(cx).update_runs(runs)
    }

    /// The projected text this participant adds to the window's selected
    /// text, or `None` when it adds none or copies through its own callback.
    pub(crate) fn projected_copy_text(&self, cx: &App) -> Option<String> {
        self.0
            .read(cx)
            .copy_item(0)
            .filter(|item| item.callback.is_none())
            .map(|item| item.fallback)
    }

    // Rich text renders its own selection; retain geometry only for word hit testing.
    pub(crate) fn set_hit_test_runs(&self, runs: &[TextSelectionRun], cx: &mut App) {
        *self.0.read(cx).runs.borrow_mut() = runs.to_vec();
    }

    /// Lets a drag from a double or triple click that this participant
    /// selected for itself, from the caret `start` to the caret `end` in
    /// window coordinates, extend the selection by the same unit through the
    /// window selection, as a shift-click after it does.
    pub(crate) fn hold_multi_click(
        &self,
        start: Bounds<Pixels>,
        end: Bounds<Pixels>,
        click_count: usize,
        cx: &mut App,
    ) {
        let Some(state) = self.window_selection(cx) else {
            return;
        };
        state.update(cx, |state, cx| {
            if let Some(unit) = state.unit_of(&self.0, start, end, click_count, cx) {
                state.hold_unit(unit, cx);
            }
        });
        // The participant is still handling the click. Its keys are resolved
        // once it is done, before it can scroll.
        let state = state.downgrade();
        cx.defer(move |cx| {
            if let Some(state) = state.upgrade() {
                WindowSelectionState::resolve_unit_keys(&state, cx);
            }
        });
    }

    /// Subscribes to participant selection notifications.
    pub fn subscribe(
        &self,
        mut callback: impl FnMut(&TextSelectionEvent, &mut App) + 'static,
        cx: &mut App,
    ) -> Subscription {
        cx.subscribe(&self.0, move |_, event, cx| callback(event, cx))
    }

    /// Subscribes `window` to refresh whenever this participant's selection changes.
    #[must_use = "retain the subscription or explicitly detach it"]
    pub fn refresh_window_on_change(&self, window: &Window, cx: &mut App) -> Subscription {
        let window = window.window_handle();
        self.subscribe(
            move |event, cx| {
                if matches!(event, TextSelectionEvent::SelectionChanged(_)) {
                    _ = window.update(cx, |_, window, _| window.refresh());
                }
            },
            cx,
        )
    }

    /// Sets the callback which focuses the participant when a drag begins in it.
    pub fn focus_with(&self, callback: impl Fn(&mut Window, &mut App) + 'static, cx: &mut App) {
        self.0
            .update(cx, |state, _| state.set_focus_handler(callback));
    }

    /// Sets the synchronous participant cleanup command used by window clear.
    pub fn clear_with(&self, callback: impl Fn(&mut App) + 'static, cx: &mut App) {
        self.0.update(cx, |state, _| state.clear_with(callback));
    }

    /// Sets a participant-specific copy projection.
    pub fn copy_with(&self, callback: impl Fn(&mut App) -> String + 'static, cx: &mut App) {
        self.0.update(cx, |state, _| state.copy_with(callback));
    }

    /// Describes the document the copy projection reads, so that it can still
    /// be read, and recognized, while a virtual list does not draw it.
    pub(crate) fn set_content(
        &self,
        owner: impl Fn(&App) -> Option<AnyEntity> + 'static,
        text: impl Fn(&App) -> SharedString + 'static,
        cx: &mut App,
    ) {
        self.0.update(cx, |state, _| {
            state.content = Some(ParticipantContent {
                owner: Rc::new(owner),
                text: Rc::new(text),
            })
        });
    }

    /// Lays out the touch handles at the ends of this participant's
    /// selection, as they were painted last frame, and gives each a hitbox
    /// where the finger takes it. Call during the participant's prepaint;
    /// hand the result to [`Self::paint_touch_handles`].
    pub fn prepaint_touch_handles(&self, window: &mut Window, cx: &App) -> TouchHandleLayout {
        let Some(state) = WindowSelectionState::existing(window, cx) else {
            return TouchHandleLayout::default();
        };
        let hitboxes = state
            .read(cx)
            .touch_handles_of(self.entity_id())
            .into_iter()
            .map(|(edge, caret)| {
                let hitbox = window.insert_hitbox(
                    TouchHandle::hit_bounds(edge, caret),
                    HitboxBehavior::BlockMouse,
                );
                (edge, hitbox)
            })
            .collect();
        TouchHandleLayout { hitboxes }
    }

    /// Paints the touch handles at the ends of this participant's selection,
    /// in `color`, where the participant is in the paint order — so whatever
    /// is drawn over the text is drawn over its handles too. Call at the end
    /// of the participant's paint, after [`Self::register`] for the frame.
    ///
    /// The handles take the finger's drag from there; Base moves the
    /// selection with it.
    pub fn paint_touch_handles(
        &self,
        layout: &TouchHandleLayout,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(state) = WindowSelectionState::existing(window, cx) else {
            return;
        };
        for (edge, caret) in state.read(cx).touch_handles_of(self.entity_id()) {
            TouchHandle::paint(edge, caret, color, window);
        }
        let bounds: Vec<Bounds<Pixels>> = layout
            .hitboxes
            .iter()
            .map(|(_, hitbox)| hitbox.bounds)
            .collect();
        if !state.read(cx).handles_painted_at(self.entity_id(), &bounds) {
            state.update(cx, |state, _| {
                state.register_handles(self.entity_id(), bounds)
            });
        }
        for (edge, hitbox) in &layout.hitboxes {
            let edge = *edge;
            // Touch: the drag is offered on the first touch, before it can
            // become a tap, a long press or a pan.
            window.on_mouse_event({
                let hitbox = hitbox.clone();
                let state = state.downgrade();
                move |event: &TouchDragEvent, phase, window, cx| {
                    if !phase.bubble()
                        || event.phase != TouchPhase::Started
                        || window.default_prevented()
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    window.prevent_default();
                    cx.stop_propagation();
                    state.update(cx, |state, cx| {
                        state.begin_edge_drag(edge, event.position, window, cx)
                    });
                    WindowSelectionState::resolve_content_keys(&state, cx);
                }
            });
            // Mouse: the same drag for a pointer.
            window.on_mouse_event({
                let hitbox = hitbox.clone();
                let state = state.downgrade();
                move |event: &MouseDownEvent, phase, window, cx| {
                    if !phase.bubble()
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    cx.stop_propagation();
                    state.update(cx, |state, cx| {
                        state.begin_edge_drag(edge, event.position, window, cx)
                    });
                    WindowSelectionState::resolve_content_keys(&state, cx);
                }
            });
        }
    }

    /// Sets a participant-specific lookup for stable virtualized content keys.
    pub fn resolve_content_key_with(
        &self,
        callback: impl Fn(Point<Pixels>, &App) -> Option<TextSelectionContentKey> + 'static,
        cx: &mut App,
    ) {
        self.0
            .update(cx, |state, _| state.resolve_content_key_with(callback));
    }

    fn downgrade(&self) -> WeakEntity<SelectableTextState> {
        self.0.downgrade()
    }
}

/// The participant on the row of `lowest`, among `candidates`, that a
/// pointer at `position` off every participant ends at. Only what shows of
/// each counts: one its clip hides entirely is left out, and `lowest` is
/// kept when nothing on its row shows. In the gap between two, the one on
/// the left when it comes first in document order: it takes the rest of its
/// lines, where the one on the right would take all of them. When the row
/// runs the other way, the nearer one, as a browser picks the closest box.
/// Past either end of the row, the one at that end.
fn beside_row<'a>(
    lowest: &'a ParticipantRegistration,
    candidates: &[&'a ParticipantRegistration],
    position: Point<Pixels>,
) -> &'a ParticipantRegistration {
    let row = visible_bounds(&lowest.registration).unwrap_or(lowest.registration.bounds);
    let is_lowest = |registration: &ParticipantRegistration| {
        Rc::ptr_eq(&registration.registration, &lowest.registration)
    };
    // Among equals, `lowest`, then the lower, then the first in document
    // order.
    let preferred =
        |(bounds, candidate): (Bounds<Pixels>, &ParticipantRegistration),
         (best_bounds, best): (Bounds<Pixels>, &ParticipantRegistration)| {
            !is_lowest(best)
                && (is_lowest(candidate)
                    || bounds.top() > best_bounds.top()
                    || (bounds.top() == best_bounds.top()
                        && candidate.document_order < best.document_order))
        };
    // The participant under the pointer's x, and the nearest on either side,
    // each with how near it is: the larger, the nearer.
    let mut under = None;
    let mut left = None;
    let mut right = None;
    for &registration in candidates {
        let Some(bounds) = visible_bounds(&registration.registration) else {
            continue;
        };
        if !on_one_row(bounds, row) {
            continue;
        }
        let (slot, nearness) = if position.x < bounds.left() {
            (&mut right, -bounds.left())
        } else if position.x > bounds.right() {
            (&mut left, bounds.right())
        } else {
            (&mut under, Pixels::ZERO)
        };
        if slot.is_none_or(|(best, best_nearness)| {
            nearness > best_nearness
                || (nearness == best_nearness && preferred((bounds, registration), best))
        }) {
            *slot = Some(((bounds, registration), nearness));
        }
    }
    let (under, left, right) = (
        under.map(|(candidate, _)| candidate),
        left.map(|(candidate, _)| candidate),
        right.map(|(candidate, _)| candidate),
    );
    match (under, left, right) {
        (Some((_, under)), _, _) => under,
        (None, Some((_, left)), Some((_, right))) if left.document_order < right.document_order => {
            left
        }
        (None, Some(left), Some(right)) => {
            let to_left = position.x - left.0.right();
            let to_right = right.0.left() - position.x;
            if to_left < to_right || (to_left == to_right && preferred(left, right)) {
                left.1
            } else {
                right.1
            }
        }
        (None, Some((_, only)), None) | (None, None, Some((_, only))) => only,
        (None, None, None) => lowest,
    }
}

/// What shows of a participant inside the elements that clip it, `None`
/// when they hide all of it. On an axis where it has no size, it shows
/// while it lies inside the clip, the clip's far edge excluded.
fn visible_bounds(registration: &TextSelectionRegistration) -> Option<Bounds<Pixels>> {
    let (bounds, clip) = (registration.bounds, registration.hitbox.content_mask.bounds);
    // In `f32`, whose `min` and `max` do not branch: this runs for every
    // participant on the pointer's row.
    let [left, top, right, bottom] =
        [bounds.left(), bounds.top(), bounds.right(), bounds.bottom()].map(f32::from);
    let [clip_left, clip_top, clip_right, clip_bottom] =
        [clip.left(), clip.top(), clip.right(), clip.bottom()].map(f32::from);
    let (shown_left, shown_right) = (left.max(clip_left), right.min(clip_right));
    let (shown_top, shown_bottom) = (top.max(clip_top), bottom.min(clip_bottom));
    let shows = |start: f32, end: f32, shown_start: f32, shown_end: f32, clip_end: f32| {
        if end > start {
            shown_end > shown_start
        } else {
            start == shown_start && start < clip_end
        }
    };
    (shows(left, right, shown_left, shown_right, clip_right)
        && shows(top, bottom, shown_top, shown_bottom, clip_bottom))
    .then(|| {
        Bounds::from_corners(
            point(px(shown_left), px(shown_top)),
            point(px(shown_right), px(shown_bottom)),
        )
    })
}

/// Whether two participants share a row: they overlap by at least half the
/// shorter one's height. One of no height shares the row of any it touches.
fn on_one_row(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    let [a_top, a_bottom, b_top, b_bottom] =
        [a.top(), a.bottom(), b.top(), b.bottom()].map(f32::from);
    let overlap = a_bottom.min(b_bottom) - a_top.max(b_top);
    let shorter = f32::from(a.size.height).min(f32::from(b.size.height));
    overlap >= shorter / 2.
}

#[derive(Clone)]
struct ParticipantRegistration {
    participant: WeakEntity<SelectableTextState>,
    registration: Rc<TextSelectionRegistration>,
    document_order: u64,
    generation: u64,
    /// Where the participant was when the last frame finished, `None` before
    /// the end of its first.
    settled: Option<SettledGeometry>,
    /// Set once a virtual list stopped drawing the participant because it
    /// scrolled out of view: see [`scrolled_out`].
    scrolled_out: Option<ScrolledOut>,
    /// Whether `document_order` comes from a complete frame.
    is_ordered: bool,
    kept: Option<Rc<KeptParticipant>>,
}

#[derive(Clone)]
struct SelectionEndpoint {
    participant: Option<WeakEntity<SelectableTextState>>,
    point: Point<Pixels>,
    inside: bool,
    inside_text: bool,
    content_key: Option<TextSelectionContentKey>,
    content_key_resolver: Option<(ContentKeyResolver, Point<Pixels>)>,
}

impl SelectionEndpoint {
    fn snapshot(&self) -> TextSelectionEndpoint {
        let snapshot = TextSelectionEndpoint::new(self.entity_id(), self.point);
        if let Some(content_key) = self.content_key {
            snapshot.with_content_key(content_key)
        } else {
            snapshot
        }
    }

    fn resolve(
        &self,
        participants: &HashMap<EntityId, ParticipantRegistration>,
    ) -> Option<Point<Pixels>> {
        let participant = self.participant.as_ref()?;
        let registration = participants.get(&participant.entity_id())?;
        participant.upgrade()?;
        Some(self.point + registration.registration.scroll_offset + registration.bounds().origin)
    }

    fn entity_id(&self) -> Option<EntityId> {
        self.participant
            .as_ref()
            .map(|participant| participant.entity_id())
    }

    /// This endpoint moved by `delta` within its participant to a caret, its
    /// content key to be resolved again.
    fn moved(&self, delta: Point<Pixels>) -> Self {
        let point = self.point + delta;
        Self {
            point,
            content_key: None,
            content_key_resolver: self
                .content_key_resolver
                .clone()
                .map(|(resolver, _)| (resolver, in_row(point))),
            ..self.clone()
        }
    }
}

/// Where to resolve the content key of a caret whose row starts at `point`:
/// just inside the row, as its top may be where the content above ends.
fn in_row(point: Point<Pixels>) -> Point<Pixels> {
    gpui::point(point.x, point.y + px(1.))
}

/// The word or line a double or triple click selected. A drag from the
/// click, and a shift-click after it, extend the selection by the same unit,
/// and it stays selected whichever way they go.
#[derive(Clone)]
struct SelectionUnit {
    click_count: usize,
    start: SelectionEndpoint,
    end: SelectionEndpoint,
    /// The heights of the rows the unit starts and ends on.
    row_heights: (Pixels, Pixels),
}

/// What a long press left behind: the handles and the edit menu.
///
/// The presentation layer draws both and reports their bounds each frame, so
/// that a press on a handle or a menu item is not taken for a press on the
/// text underneath, which would clear the very selection they belong to.
#[derive(Default)]
struct TouchSelection {
    /// The current selection was made by touch and carries handles.
    active: bool,
    menu_open: bool,
    drag: Option<EdgeDrag>,
    /// Where the menu was painted this frame, and the frame before: a press
    /// arrives between frames, and the surfaces may have moved in the one
    /// that has not painted yet.
    ui_bounds: Vec<Bounds<Pixels>>,
    previous_ui_bounds: Vec<Bounds<Pixels>>,
    /// Where each participant last painted its handles. A participant drawn
    /// from an earlier frame, which does not paint again, still shows its
    /// handles where it painted them; one that paints again replaces them.
    handle_bounds: HashMap<EntityId, Vec<Bounds<Pixels>>>,
    /// The ends as last laid out: `(start, end, start_visible, end_visible)`.
    /// A frame in which no participant paints a selection — the cursor sits
    /// between two characters mid-drag — would otherwise lose the handle the
    /// finger holds, and with it the rest of the drag.
    last_edges: std::cell::Cell<Option<(Bounds<Pixels>, Bounds<Pixels>, bool, bool)>>,
}

impl TouchSelection {
    fn covers(&self, position: Point<Pixels>) -> bool {
        self.active
            && self
                .ui_bounds
                .iter()
                .chain(&self.previous_ui_bounds)
                .chain(self.handle_bounds.values().flatten())
                .any(|bounds| bounds.contains(&position))
    }

    /// Whether the handles or the menu were painted in either of the last
    /// two frames, which [`Self::begin_frame`] has to shift.
    fn painted_any(&self) -> bool {
        !self.ui_bounds.is_empty() || !self.previous_ui_bounds.is_empty()
    }

    /// A new frame begins: what was painted last frame is kept one frame more.
    fn begin_frame(&mut self) {
        self.previous_ui_bounds = std::mem::take(&mut self.ui_bounds);
    }

    /// Drops the handles and the menu; returns whether there were any.
    fn reset(&mut self) -> bool {
        let had = self.active;
        self.handle_bounds.clear();
        self.active = false;
        self.menu_open = false;
        self.drag = None;
        self.last_edges.set(None);
        had
    }
}

/// The window selection resolved to the participants it reaches between.
struct SelectionSpan {
    snapshot: TextSelectionSnapshot,
    anchor: SpanEnd,
    cursor: SpanEnd,
    containment: Containment,
}

impl SelectionSpan {
    /// How much of the participant `id` is selected, `None` when it takes no
    /// part.
    fn coverage_of(
        &self,
        id: EntityId,
        registration: &ParticipantRegistration,
    ) -> Option<TextSelectionCoverage> {
        let (is_anchor, is_cursor) = (id == self.anchor.id, id == self.cursor.id);
        if self.anchor.id == self.cursor.id {
            return is_anchor.then_some(TextSelectionCoverage::Bounded);
        }
        if registration.registration.containment != self.containment {
            return None;
        }
        if !is_anchor && !is_cursor {
            let start = self.anchor.order.min(self.cursor.order);
            let end = self.anchor.order.max(self.cursor.order);
            return (start..=end)
                .contains(&registration.document_order)
                .then_some(TextSelectionCoverage::Full);
        }
        Some(if is_anchor == (self.anchor.order < self.cursor.order) {
            TextSelectionCoverage::ToEnd
        } else {
            TextSelectionCoverage::FromStart
        })
    }
}

/// Automatic order is committed only after all live TextViews have painted.
/// A partial frame is a subsequence of that order, not a new document.
#[derive(Default)]
struct ParticipantPaintOrder {
    next: u64,
    painted: Vec<EntityId>,
    last: Option<u64>,
    dirty: bool,
    refresh_requested: bool,
}

/// Window-local generic text-selection state.
#[derive(Default)]
struct WindowSelectionState {
    /// What each participant painted this frame, or last painted. Painting
    /// reports it without changing the selection: see
    /// [`WindowSelectionState::register_quietly`].
    participants: RefCell<HashMap<EntityId, ParticipantRegistration>>,
    active_scope: TextSelectionScopeId,
    /// A prepaint projection owned by this window and reset with its selection.
    table_cell_anchor: Cell<Option<(TextSelectionEndpoint, Bounds<Pixels>)>>,
    touch_select_all: bool,
    anchor: Option<SelectionEndpoint>,
    cursor: Option<SelectionEndpoint>,
    pending_extension_anchor: Option<SelectionEndpoint>,
    unit: Option<SelectionUnit>,
    /// The content keys of the start and the end of `unit` at the click, for
    /// when they are out of view.
    unit_keys: Cell<[Option<TextSelectionContentKey>; 2]>,
    is_selecting: bool,
    did_hit_text: bool,
    frame_generation: Cell<u64>,
    finish_frame_scheduled: Cell<bool>,
    layer_painted: Cell<bool>,
    paint_order: RefCell<ParticipantPaintOrder>,
    /// Participants given an updated snapshot while drawing. Their observers
    /// run after the frame, including adapters which registered after paint.
    draw_changed: RefCell<HashMap<EntityId, WeakEntity<SelectableTextState>>>,
    refresh_held_cursor: Cell<bool>,
    /// When a wheel or a finger last scrolled since the last frame finished.
    scrolled_at: Cell<Option<Instant>>,
    /// Whether that scroll led to the frame being drawn.
    scrolled: Cell<bool>,
    /// Whether text the drag had not selected left a list, and could not be
    /// kept out of view. Until the selection is cleared, no row is.
    drag_lost_row: Cell<bool>,
    touch_edges_moved: Cell<bool>,
    #[cfg(test)]
    snapshot_visits: Cell<usize>,
    mouse_down_prepared: bool,
    mouse_lifecycle: Vec<Subscription>,
    auto_scroll: AutoScroll,
    /// Where the anchor's text was when the last synthetic wheel went out,
    /// and how many went out without moving it. A container at its end
    /// cannot scroll further; pushing it on would only make one that
    /// bounces stretch and snap back on every tick.
    auto_scroll_stall: (Option<(Bounds<Pixels>, Point<Pixels>)>, u8),
    touch: TouchSelection,
    /// The hitboxes where a press keeps the selection, by element (see
    /// [`crate::ElementExt::keep_text_selection`]). One drawn from an earlier
    /// frame (a cached view) keeps its hitbox, and one no longer drawn never
    /// hits again. GPUI cannot tell the two apart, so an entry stays for the
    /// window's lifetime: one per element id.
    keep_regions: HashMap<GlobalElementId, Hitbox>,
    /// Where each element marked with
    /// [`crate::ElementExt::contain_text_selection`] was drawn, with how many
    /// such elements enclose it and when it was drawn. Kept like
    /// `keep_regions`.
    containment_regions: HashMap<GlobalElementId, ContainmentRegion>,
    /// Counts the containment regions drawn, to order overlapping ones.
    containment_draws: u64,
    /// The containment the current drag stays in, taken from where it was
    /// pressed. `None` when the gesture started on a participant's text, and
    /// the anchor's containment applies.
    drag_containment: Option<Containment>,
    /// This entity, so that touch changes can notify observers from paths that
    /// only hold an [`App`].
    entity_id: Option<EntityId>,
}

impl WindowSelectionState {
    fn resolve_content_keys(state: &Entity<Self>, cx: &mut App) {
        let pending = state.read_with(cx, |state, _| {
            [
                state
                    .anchor
                    .as_ref()
                    .and_then(|endpoint| endpoint.content_key_resolver.clone()),
                state
                    .cursor
                    .as_ref()
                    .and_then(|endpoint| endpoint.content_key_resolver.clone()),
            ]
        });
        // Nothing to resolve and no selection to publish: an event that
        // changed nothing does not change the state either.
        if pending.iter().all(Option::is_none) && !state.read(cx).is_active() {
            return;
        }
        let resolved =
            pending.map(|pending| pending.and_then(|(callback, point)| callback(point, cx)));
        state.update(cx, |state, cx| {
            if let (Some(endpoint), Some(key)) = (state.anchor.as_mut(), resolved[0]) {
                endpoint.content_key = Some(key);
                endpoint.content_key_resolver = None;
            }
            if let (Some(endpoint), Some(key)) = (state.cursor.as_mut(), resolved[1]) {
                endpoint.content_key = Some(key);
                endpoint.content_key_resolver = None;
            }
            state.publish_snapshots(cx);
        });
    }

    /// Resolves the content keys of the held unit while it is in view.
    fn resolve_unit_keys(state: &Entity<Self>, cx: &App) {
        let state = state.read(cx);
        if let Some(unit) = &state.unit {
            let keys = [&unit.start, &unit.end].map(|endpoint| {
                let (resolver, point) = endpoint.content_key_resolver.as_ref()?;
                resolver(*point, cx)
            });
            state.unit_keys.set(keys);
        }
    }

    fn acquire(window_id: gpui::WindowId, cx: &mut App) -> Entity<Self> {
        if !cx.has_global::<SelectionStateRegistry>() {
            cx.set_global(SelectionStateRegistry::default());
        }
        if let Some(state) = cx
            .global::<SelectionStateRegistry>()
            .0
            .get(&window_id)
            .and_then(WeakEntity::upgrade)
        {
            return state;
        }

        let active_scope = if cx.has_global::<PendingTextSelectionScopes>() {
            cx.global_mut::<PendingTextSelectionScopes>()
                .0
                .remove(&window_id)
                .unwrap_or_default()
        } else {
            TextSelectionScopeId::default()
        };

        let state = cx.new(move |cx| {
            let entity_id = cx.entity_id();
            cx.on_release(move |state: &mut WindowSelectionState, cx| {
                let handlers = state.clear_state(cx);
                if cx.has_global::<SelectionStateRegistry>() {
                    let registry = &mut cx.global_mut::<SelectionStateRegistry>().0;
                    if registry
                        .get(&window_id)
                        .is_some_and(|state| state.entity_id() == entity_id)
                    {
                        registry.remove(&window_id);
                    }
                }
                if !handlers.is_empty() {
                    cx.defer(move |cx| dispatch_clear_handlers(handlers, cx));
                }
            })
            .detach();
            Self {
                active_scope,
                entity_id: Some(entity_id),
                ..Self::default()
            }
        });
        cx.global_mut::<SelectionStateRegistry>()
            .0
            .insert(window_id, state.downgrade());
        state
    }

    #[cfg(test)]
    fn ensure(window: &Window, cx: &mut App) -> Entity<Self> {
        Self::acquire(window.window_handle().window_id(), cx)
    }

    fn existing(window: &Window, cx: &App) -> Option<Entity<Self>> {
        if !cx.has_global::<SelectionStateRegistry>() {
            return None;
        }
        cx.global::<SelectionStateRegistry>()
            .0
            .get(&window.window_handle().window_id())
            .and_then(WeakEntity::upgrade)
    }

    /// Updates the active scope. Participants from other scopes cannot participate.
    #[cfg(test)]
    fn set_active_scope(&mut self, scope: TextSelectionScopeId, cx: &mut App) {
        let handlers = self.set_active_scope_state(scope, cx);
        dispatch_clear_handlers(handlers, cx);
    }

    fn set_active_scope_state(
        &mut self,
        scope: TextSelectionScopeId,
        cx: &mut App,
    ) -> Vec<ClearHandler> {
        if self.active_scope == scope {
            return Vec::new();
        }
        let handlers = self.clear_state(cx);
        self.active_scope = scope;
        self.publish_snapshots(cx);
        handlers
    }

    /// Sweeps participants after a rendered frame has completed.
    ///
    /// Registrations are stamped with the current generation while any sibling
    /// is painting. Sweeping only after paint makes registration independent of
    /// whether a participant or the lifecycle element paints first.
    ///
    /// A missed generation alone does not mean the participant left the window:
    /// a cached view replays its recorded frame, painting the same text at the
    /// same place without running any of its elements. Such a participant keeps
    /// the registration it last reported, which still describes what is on
    /// screen; only one whose element GPUI has dropped is swept.
    ///
    /// Removing an endpoint also retires the window's gesture. Clearing only
    /// the participant snapshot would restore that selection if its retained
    /// entity were registered again.
    #[cfg(test)]
    fn finish_frame(&mut self, cx: &mut App) -> Vec<ClearHandler> {
        let stale = self.stale_participants(true);
        let mut handlers = if self.endpoint_departed(&stale) {
            self.clear_state(cx)
        } else {
            Vec::new()
        };
        let departed = self.remove_stale_participants(stale);
        handlers.extend(clear_departed_participants(departed, cx));
        self.finish_registrations();
        self.publish_snapshots(cx);
        handlers
    }

    fn stale_participants(
        &self,
        full_frame: bool,
    ) -> Vec<(EntityId, WeakEntity<SelectableTextState>)> {
        let generation = self.frame_generation.get();
        self.participants
            .borrow()
            .iter()
            .filter(|(_, participant)| !participant.is_scrolled_out())
            .filter_map(|(id, participant)| {
                let registration = &participant.registration;
                let missed_frame = participant.generation != generation
                    && !registration.is_rendered()
                    && (full_frame || registration.rendered.is_some());
                (missed_frame || participant.participant.upgrade().is_none())
                    .then(|| (*id, participant.participant.clone()))
            })
            .collect()
    }

    fn endpoint_departed(&self, stale: &[(EntityId, WeakEntity<SelectableTextState>)]) -> bool {
        stale.iter().any(|(id, _)| {
            self.endpoints()
                .any(|endpoint| endpoint.entity_id() == Some(*id))
        })
    }

    /// The ends of the selection, and those it may still be extended from.
    fn endpoints(&self) -> impl Iterator<Item = &SelectionEndpoint> {
        [
            self.anchor.as_ref(),
            self.cursor.as_ref(),
            self.pending_extension_anchor.as_ref(),
        ]
        .into_iter()
        .flatten()
        .chain(self.unit.iter().flat_map(|unit| [&unit.start, &unit.end]))
    }

    fn remove_stale_participants(
        &self,
        stale: Vec<(EntityId, WeakEntity<SelectableTextState>)>,
    ) -> Vec<Entity<SelectableTextState>> {
        let mut participants = self.participants.borrow_mut();
        stale
            .into_iter()
            .filter_map(|(id, participant)| {
                participants.remove(&id);
                participant.upgrade()
            })
            .collect()
    }

    /// Finishes bookkeeping through a read of the window entity. Updating it
    /// would invalidate every retained view that registered a participant.
    /// Returns whether one complete frame is needed to recover paint order.
    fn finish_registrations(&self) -> bool {
        let generation = self.frame_generation.get();
        let mut participants = self.participants.borrow_mut();
        let mut order = self.paint_order.borrow_mut();
        let complete = participants.values().all(|participant| {
            participant.is_scrolled_out()
                || !participant.registration.paint_order
                || participant.generation == generation
        });
        let refresh = if complete {
            let mut next = 0;
            let painted = std::mem::take(&mut order.painted);
            for id in Self::with_scrolled_out(painted, &participants) {
                if let Some(participant) = participants.get_mut(&id)
                    && participant.registration.paint_order
                {
                    next += 1;
                    participant.document_order = next;
                    participant.is_ordered = true;
                }
            }
            order.next = next;
            order.dirty = false;
            order.refresh_requested = false;
            false
        } else {
            let refresh = order.dirty && !order.refresh_requested;
            order.refresh_requested |= refresh;
            order.painted.clear();
            refresh
        };
        participants
            .values_mut()
            .for_each(ParticipantRegistration::settle);
        order.last = None;
        self.finish_frame_scheduled.set(false);
        self.layer_painted.set(false);
        self.frame_generation.set(generation.wrapping_add(1));
        refresh
    }

    fn schedule_finish_frame(&self) -> bool {
        !self.finish_frame_scheduled.replace(true)
    }

    /// Whether there is a selection, or a gesture or touch selection that
    /// may make one: what painting the participants reports can change it.
    fn is_active(&self) -> bool {
        self.anchor.is_some()
            || self.cursor.is_some()
            || self.pending_extension_anchor.is_some()
            || self.is_selecting
            || self.refresh_held_cursor.get()
            || self.touch.active
    }

    /// Records one participant in constant time, even during a selection.
    /// Full publication belongs to input handling or the end of the frame,
    /// never to each participant's draw callback.
    fn register_quietly(
        &self,
        selection: &TextSelectionHandle,
        registration: TextSelectionRegistration,
    ) {
        let mut participants = self.participants.borrow_mut();
        let previous = participants.get(&selection.entity_id());
        let settled = previous.and_then(|previous| previous.settled);
        let is_ordered = previous.is_some_and(|previous| previous.is_ordered);
        if self.is_selecting
            && registration.self_scroll
            && self.anchor.as_ref().and_then(SelectionEndpoint::entity_id)
                == Some(selection.entity_id())
            && previous.is_some_and(|previous| {
                previous.registration.scroll_offset != registration.scroll_offset
                    || previous.registration.bounds != registration.bounds
            })
        {
            self.refresh_held_cursor.set(true);
        }
        // The handles sit on the painted ends; when those moved — a scroll, a
        // reflow, a select-all — whoever draws the handles needs to know.
        if self.touch.active
            && previous.is_none_or(|previous| {
                previous.registration.selection_edges != registration.selection_edges
            })
        {
            self.touch_edges_moved.set(true);
        }
        let generation = self.frame_generation.get();
        let document_order = if registration.paint_order {
            let mut order = self.paint_order.borrow_mut();
            let previous = previous.filter(|previous| previous.registration.paint_order);
            let number = previous.map_or_else(
                || {
                    order.next += 1;
                    order.dirty = true;
                    order.next
                },
                |previous| previous.document_order,
            );
            // Reparenting an element changes its keyed marker and may move it
            // among retained siblings. Geometry alone is not a topology change:
            // scrolling an ancestor moves its text without changing its order.
            if previous.is_some_and(|previous| {
                previous
                    .registration
                    .rendered
                    .as_ref()
                    .map(|marker| marker.entity_id())
                    != registration
                        .rendered
                        .as_ref()
                        .map(|marker| marker.entity_id())
            }) {
                order.dirty = true;
            }
            let inverted = order.last.is_some_and(|last| last > number);
            order.dirty |= inverted;
            order.last = Some(number);
            // As with geometry, a handle painted twice takes its last position.
            order.painted.push(selection.entity_id());
            number
        } else {
            registration.document_order
        };
        participants.insert(
            selection.entity_id(),
            ParticipantRegistration {
                participant: selection.downgrade(),
                registration: Rc::new(registration),
                document_order,
                generation,
                settled,
                scrolled_out: None,
                is_ordered,
                kept: None,
            },
        );
    }

    #[cfg(test)]
    fn register_participant(
        &mut self,
        selection: TextSelectionHandle,
        registration: TextSelectionRegistration,
        cx: &mut App,
    ) {
        self.register_quietly(&selection, registration);
        self.publish_snapshots(cx);
    }

    /// Starts a selection gesture using bounds hit testing (useful to adapters/tests).
    #[cfg(test)]
    fn begin(&mut self, position: Point<Pixels>, extend: bool, cx: &mut App) {
        self.begin_impl(position, extend, false, None, cx);
    }

    /// Updates the current gesture using bounds hit testing.
    #[cfg(test)]
    fn update(&mut self, position: Point<Pixels>, cx: &mut App) {
        self.update_impl(position, None, cx);
    }

    /// Ends the current gesture and keeps its selection visible.
    pub fn end(&mut self, cx: &mut App) {
        self.pending_extension_anchor = None;
        if !self.is_selecting {
            return;
        }
        self.is_selecting = false;
        if !self.did_hit_text {
            self.anchor = None;
            self.cursor = None;
        }
        self.stop_anchor_auto_scroll(cx);
        self.publish_snapshots(cx);
    }

    /// Clears both window selection and every participant's local selection.
    pub fn clear(&mut self, cx: &mut App) {
        let handlers = self.clear_state(cx);
        dispatch_clear_handlers(handlers, cx);
    }

    fn clear_state(&mut self, cx: &mut App) -> Vec<ClearHandler> {
        self.draw_changed.get_mut().clear();
        self.table_cell_anchor.set(None);
        self.touch_select_all = false;
        self.stop_anchor_auto_scroll(cx);
        self.anchor = None;
        self.cursor = None;
        self.pending_extension_anchor = None;
        self.unit = None;
        self.drag_containment = None;
        self.is_selecting = false;
        self.did_hit_text = false;
        if self.touch.reset() {
            self.touch_changed(cx);
        }
        self.clear_participants(cx)
    }

    /// Clears the selection of every participant, forgetting those only it
    /// kept.
    fn clear_participants(&mut self, cx: &mut App) -> Vec<ClearHandler> {
        self.prune_dead_participants();
        let handlers = self
            .participants
            .borrow()
            .values()
            .filter_map(|registration| registration.participant.upgrade())
            .filter_map(|participant| participant.update(cx, |state, cx| state.clear_state(cx)))
            .collect();
        self.drop_scrolled_out();
        handlers
    }

    /// Tells whoever draws the handles and the menu that they changed.
    ///
    /// Deferred, because the change may come from a participant painting its
    /// selection ends: a notification raised inside a draw marks the view
    /// dirty but starts no frame, and the handles would sit where they were
    /// until something else redrew the window.
    ///
    /// The participants in the selection hear it too: they paint the
    /// handles, and lay the handles' hitboxes out from the ends they painted
    /// last frame, so they render once more. A participant under a cached
    /// view would otherwise not, and the next frame would replay this one,
    /// with no hitbox where a handle is.
    fn touch_changed(&self, cx: &mut App) {
        let participants = self
            .participants
            .borrow()
            .values()
            .filter_map(|registration| registration.participant.upgrade())
            .filter(|participant| participant.read(cx).snapshot.is_some())
            .collect::<Vec<_>>();
        let entity_id = self.entity_id;
        cx.defer(move |cx| {
            for participant in participants {
                participant.update(cx, |_, cx| {
                    cx.emit(TextSelectionEvent::TouchSelectionChanged)
                });
            }
            if let Some(entity_id) = entity_id {
                cx.notify(entity_id);
            }
        });
    }

    fn copy_items(&self, cx: &App) -> Vec<CopyItem> {
        self.participants
            .borrow()
            .values()
            .filter_map(|registration| {
                let participant = registration.participant.upgrade()?;
                let participant = participant.read(cx);
                if registration.is_scrolled_out() {
                    participant.scrolled_out_copy_item(registration.document_order)
                } else {
                    participant.copy_item(registration.document_order)
                }
            })
            .collect()
    }

    #[cfg(test)]
    fn selected_text(&self, cx: &mut App) -> String {
        resolve_copy_items(self.copy_items(cx), cx)
    }

    /// Whether the current endpoints take in at least one character of some
    /// participant's painted text, as opposed to two points with nothing
    /// between them.
    fn selects_text(&self, cx: &App) -> bool {
        self.snapshot().is_some()
            && self.participants.borrow().values().any(|registration| {
                registration
                    .participant
                    .upgrade()
                    .is_some_and(|participant| {
                        let participant = participant.read(cx);
                        project_ranges(participant.snapshot, &participant.runs.borrow())
                            .ranges()
                            .iter()
                            .any(|range| range.as_ref().is_some_and(|range| !range.is_empty()))
                    })
            })
    }

    /// Returns whether a drag or a participant-local selection is active.
    pub fn has_selection(&self, cx: &App) -> bool {
        self.snapshot().is_some()
            || self.participants.borrow().values().any(|registration| {
                registration
                    .participant
                    .upgrade()
                    .is_some_and(|participant| participant.read(cx).local_selection)
            })
    }

    /// Returns the current resolved selection endpoints.
    pub fn snapshot(&self) -> Option<TextSelectionSnapshot> {
        if !self.did_hit_text {
            return None;
        }
        let anchor_endpoint = self.anchor.as_ref()?;
        let cursor_endpoint = self.cursor.as_ref()?;
        let anchor = anchor_endpoint.resolve(&self.participants.borrow())?;
        let cursor = cursor_endpoint.resolve(&self.participants.borrow())?;
        let (anchor, cursor) = self.hold_out_of_view_ends(anchor, cursor);
        (anchor != cursor).then(|| {
            TextSelectionSnapshot::new(anchor_endpoint.snapshot(), cursor_endpoint.snapshot())
                .with_selecting(self.is_selecting)
                .with_window_points(Some(TextSelectionWindowPoints { anchor, cursor }))
        })
    }

    /// Returns whether a drag is currently in progress.
    #[cfg(test)]
    fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    fn prepare_for_mouse_down(&mut self, extend: bool, cx: &mut App) -> Vec<ClearHandler> {
        let pending_extension_anchor = extend.then(|| self.anchor.clone()).flatten();
        let unit = extend.then(|| self.unit.take()).flatten();
        if !extend {
            self.table_cell_anchor.set(None);
            self.touch_select_all = false;
        }
        self.stop_anchor_auto_scroll(cx);
        self.anchor = None;
        self.cursor = None;
        self.pending_extension_anchor = None;
        self.unit = unit;
        self.is_selecting = false;
        self.did_hit_text = false;
        if self.touch.reset() {
            self.touch_changed(cx);
        }
        let handlers = self.clear_participants(cx);
        self.pending_extension_anchor = pending_extension_anchor;
        handlers
    }

    /// The touch selection laid out for its handles and edit menu.
    ///
    /// The ends come from the participants: the first selected character of
    /// the earliest participant in document order and the last of the latest.
    /// A participant whose selection is entirely scrolled away paints no ends,
    /// so the handles disappear with the text they mark.
    fn touch_selection(&self) -> Option<TouchSelectionSnapshot> {
        if !self.touch.active {
            return None;
        }
        // Each end with its owner's viewport: an end scrolled out of its
        // participant gets no handle.
        let mut start: Option<(u64, Bounds<Pixels>, bool)> = None;
        let mut end: Option<(u64, Bounds<Pixels>, bool)> = None;
        for registration in self.participants.borrow().values() {
            let geometry = &registration.registration;
            if geometry.scope != self.active_scope || registration.participant.upgrade().is_none() {
                continue;
            }
            let Some((edge_start, edge_end)) = geometry.selection_edges else {
                continue;
            };
            let (edge_start, edge_end) = (
                edge_start + registration.offset(),
                edge_end + registration.offset(),
            );
            let order = registration.document_order;
            let viewport = geometry.hitbox.bounds;
            let caret_in_view =
                |edge, viewport| !registration.is_scrolled_out() && caret_in_view(edge, viewport);
            if start.is_none_or(|(best, ..)| order < best) {
                start = Some((order, edge_start, caret_in_view(edge_start, viewport)));
            }
            if end.is_none_or(|(best, ..)| order >= best) {
                end = Some((order, edge_end, caret_in_view(edge_end, viewport)));
            }
        }
        let edges = match (start, end) {
            (Some((_, start, start_visible)), Some((_, end, end_visible))) => {
                let edges = (start, end, start_visible, end_visible);
                self.touch.last_edges.set(Some(edges));
                edges
            }
            _ if self.touch.drag.is_some() => self.touch.last_edges.get()?,
            _ => return None,
        };
        let (start, end, start_visible, end_visible) = edges;
        Some(
            TouchSelectionSnapshot::new(start, end)
                .with_edge_visible(SelectionEdge::Start, start_visible)
                .with_edge_visible(SelectionEdge::End, end_visible)
                .with_menu_open(self.touch.menu_open)
                .with_dragging(self.touch.drag.map(|drag| drag.edge())),
        )
    }

    /// The handles `participant` paints: the start when no participant
    /// earlier in document order has a selection end, the end when none
    /// later has. Participants paint in document order, so a later one that
    /// takes the end over has registered its ends by the time it asks.
    fn touch_handles_of(&self, participant: EntityId) -> Vec<(SelectionEdge, Bounds<Pixels>)> {
        if !self.touch.active {
            return Vec::new();
        }
        let Some(own) = self.participants.borrow().get(&participant).cloned() else {
            return Vec::new();
        };
        let Some((start, end)) = own.registration.selection_edges else {
            return Vec::new();
        };
        if start == end {
            return Vec::new();
        }
        let order = own.document_order;
        let participants = self.participants.borrow();
        let others = participants.iter().filter(|(id, registration)| {
            **id != participant
                && registration.registration.scope == self.active_scope
                && registration.registration.selection_edges.is_some()
                && registration.participant.upgrade().is_some()
        });
        let (mut earlier, mut later) = (false, false);
        for (_, registration) in others {
            let other = registration.document_order;
            earlier |= other < order;
            later |= other > order;
        }
        let viewport = own.registration.hitbox.bounds;
        let mut handles = Vec::with_capacity(2);
        if !earlier && caret_in_view(start, viewport) {
            handles.push((SelectionEdge::Start, start));
        }
        if !later && caret_in_view(end, viewport) {
            handles.push((SelectionEdge::End, end));
        }
        handles
    }

    /// Keeps the selection a long press made, and opens the edit menu over it.
    fn keep_touch_selection(&mut self, cx: &mut App) {
        self.touch.active = self.snapshot().is_some();
        self.touch.menu_open = self.touch.active;
        self.touch.drag = None;
        self.touch_changed(cx);
    }

    /// Records where the menu is painted this frame.
    fn register_touch_ui(&mut self, bounds: Bounds<Pixels>) {
        self.touch.ui_bounds.push(bounds);
    }

    /// Whether a press at `position` acts on the selection instead of
    /// replacing it: one on a touch handle, the edit menu or an element
    /// marked with [`crate::ElementExt::keep_text_selection`].
    fn keeps_selection_at(&self, position: Point<Pixels>, window: &Window) -> bool {
        // the bounds first: each hit test walks the frame's hitboxes
        self.touch.covers(position)
            || self.keep_regions.values().any(|hitbox| {
                hitbox.bounds.contains(&position) && hitbox.is_hovered_at(position, window)
            })
    }

    /// Whether `bounds` are where `participant` painted its handles last.
    fn handles_painted_at(&self, participant: EntityId, bounds: &[Bounds<Pixels>]) -> bool {
        self.touch
            .handle_bounds
            .get(&participant)
            .map_or(bounds.is_empty(), |painted| painted == bounds)
    }

    /// Records where `participant` painted its handles, which replace those
    /// it painted before.
    fn register_handles(&mut self, participant: EntityId, bounds: Vec<Bounds<Pixels>>) {
        self.touch.handle_bounds.insert(participant, bounds);
    }

    fn close_edit_menu(&mut self, cx: &mut App) {
        if !self.touch.menu_open {
            return;
        }
        self.touch.menu_open = false;
        self.touch_changed(cx);
    }

    /// The handles follow the text, but the menu would sit over whatever
    /// scrolls underneath it: it steps aside while a finger scrolls and comes
    /// back over the handles once the finger lifts.
    fn edit_menu_on_scroll(&mut self, phase: TouchPhase, cx: &mut App) {
        if !self.touch.active || self.touch.drag.is_some() {
            return;
        }
        match phase {
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if !self.touch.menu_open {
                    self.touch.menu_open = true;
                    self.touch_changed(cx);
                }
            }
            _ => self.close_edit_menu(cx),
        }
    }

    /// Selects all of the participant the touch selection started in.
    ///
    /// This stays a point selection — anchored on the participant's first
    /// line of text, ending on its last — rather than switching the
    /// participant to a local select-all: one selection, painted, reported
    /// and copied the one way, with handles that drag on from its ends.
    fn select_all_touched(&mut self, cx: &mut App) {
        if !self.touch.active {
            return;
        }
        let Some((participant, registration)) = self.anchor_registration() else {
            return;
        };
        // From the participant's text runs, not its painted line bounds:
        // those are clipped to the viewport, and a message taller than the
        // screen would only select what is on it.
        let (anchor, cursor) = {
            let runs = &participant.read(cx).runs.borrow();
            let (Some(first), Some(last)) = (
                runs.iter().min_by_key(|run| run.document_order),
                runs.iter().max_by_key(|run| run.document_order),
            ) else {
                return;
            };
            let (Some(start), Some(end)) = (
                first.layout.position_for_index(0),
                last.layout.position_for_index(last.text.len()),
            ) else {
                return;
            };
            // Just inside the first and the last glyph, mid-line, so both
            // land on text.
            let inset = px(1.);
            (
                point(start.x + inset, start.y + first.layout.line_height() / 2.),
                point(end.x - inset, end.y + last.layout.line_height() / 2.),
            )
        };
        let content_key_resolver = participant.read(cx).content_key_resolver.clone();
        let to_endpoint = |window_point: Point<Pixels>| {
            let content_point =
                window_point - registration.bounds.origin - registration.scroll_offset;
            SelectionEndpoint {
                participant: Some(participant.downgrade()),
                point: content_point,
                inside: true,
                inside_text: true,
                content_key: None,
                content_key_resolver: content_key_resolver
                    .clone()
                    .map(|resolver| (resolver, content_point)),
            }
        };
        self.table_cell_anchor.set(None);
        self.touch_select_all = true;
        self.anchor = Some(to_endpoint(anchor));
        self.cursor = Some(to_endpoint(cursor));
        self.did_hit_text = true;
        self.is_selecting = false;
        self.touch.menu_open = true;
        self.publish_snapshots(cx);
        self.touch_changed(cx);
    }

    /// Starts dragging one end of the touch selection from `finger`.
    ///
    /// The selection is rebuilt from the painted ends, anchored at the end that
    /// stays: a select-all or a word selection becomes an ordinary point
    /// selection which the drag then extends.
    fn begin_edge_drag(
        &mut self,
        edge: SelectionEdge,
        finger: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(snapshot) = self.touch_selection() else {
            return;
        };
        // The held end cannot be hit out of view: it stays as it is, with the
        // rows from there on.
        let held_out_of_view = self.scrolled_out_end(edge.opposite());
        let scrolled_out = held_out_of_view
            .is_some()
            .then(|| self.scrolled_out_participants())
            .unwrap_or_default();
        let handlers = self.prepare_for_mouse_down(false, cx);
        dispatch_clear_handlers(handlers, cx);
        self.participants.get_mut().extend(scrolled_out);
        let held = snapshot.edge(edge.opposite());
        // Just inside the held end, so the anchor lands on the character it
        // marks rather than on the boundary between two participants.
        let nudge = px(1.);
        let anchor_point = match edge {
            SelectionEdge::Start => point(held.left() - nudge, held.center().y),
            SelectionEdge::End => point(held.left() + nudge, held.center().y),
        };
        let anchor =
            held_out_of_view.unwrap_or_else(|| self.endpoint(anchor_point, None, None, cx));
        let drag = EdgeDrag::begin(edge, snapshot.edge(edge), finger);
        let containment = self.containment_of(&anchor);
        let cursor = self.endpoint(
            drag.text_position(finger),
            Some(window),
            containment.as_ref(),
            cx,
        );
        self.did_hit_text = anchor.inside_text || cursor.inside_text;
        self.anchor = Some(anchor);
        self.cursor = Some(cursor);
        self.drag_containment = None;
        self.is_selecting = true;
        self.touch.active = true;
        self.touch.menu_open = false;
        self.touch.drag = Some(drag);
        self.publish_snapshots(cx);
        self.touch_changed(cx);
    }

    fn update_edge_drag(&mut self, finger: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = self.touch.drag else {
            return;
        };
        let before = self.cursor.clone();
        self.update_in_window(drag.text_position(finger), window, cx);
        // A handle never collapses the selection: at the other end it stops,
        // and the finger has to pass that end, onto text, to swap the two.
        if !self.selects_text(cx) {
            self.cursor = before;
            self.publish_snapshots(cx);
            return;
        }
        // Dragging one end past the other swaps them: the cursor now lies
        // before the anchor, so the finger holds what became the start.
        if let Some(points) = self
            .snapshot()
            .and_then(|snapshot| snapshot.window_points())
        {
            let (anchor, cursor) = (points.anchor(), points.cursor());
            let cursor_first = cursor.y < anchor.y || (cursor.y == anchor.y && cursor.x < anchor.x);
            let edge = if cursor_first {
                SelectionEdge::Start
            } else {
                SelectionEdge::End
            };
            if let Some(drag) = self.touch.drag.as_mut() {
                drag.set_edge(edge);
            }
        }
        self.touch_changed(cx);
    }

    fn end_edge_drag(&mut self, cx: &mut App) {
        if self.touch.drag.take().is_none() {
            return;
        }
        self.end(cx);
        self.keep_touch_selection(cx);
    }

    fn begin_in_window(
        &mut self,
        position: Point<Pixels>,
        extend: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.begin_impl(position, extend, true, Some(window), cx);
    }

    fn update_in_window(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !cx.has_active_drag() {
            self.update_impl(position, Some(window), cx);
            self.update_auto_scroll(position, window, cx);
        }
    }

    /// Selects the word or line under `position`, and returns it.
    fn select_at(
        &mut self,
        position: Point<Pixels>,
        click_count: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<SelectionUnit> {
        GlobalState::init(cx);
        if GlobalState::is_text_selection_suppressed(cx) {
            return None;
        }
        // Beside a participant's text, as on its blank space, the clicks
        // still select its nearest word or line.
        let hit = self.endpoint(position, Some(window), None, cx);
        if !hit.inside {
            return None;
        }
        let participant = hit.participant?.upgrade()?;
        let (start, end) =
            carets_for_multi_click(&participant.read(cx).runs.borrow(), position, click_count)?;
        let unit = self.unit_of(&participant, start, end, click_count, cx)?;
        self.anchor = Some(unit.start.clone());
        self.cursor = Some(unit.end.clone());
        self.drag_containment = None;
        self.did_hit_text = true;
        self.is_selecting = false;
        participant.update(cx, |state, cx| state.focus(window, cx));
        self.publish_snapshots(cx);
        Some(unit)
    }

    /// The word or line of `participant` from the caret `start` to the caret
    /// `end`, both in window coordinates, that `click_count` clicks selected.
    fn unit_of(
        &self,
        participant: &Entity<SelectableTextState>,
        start: Bounds<Pixels>,
        end: Bounds<Pixels>,
        click_count: usize,
        cx: &App,
    ) -> Option<SelectionUnit> {
        let registration = self
            .participants
            .borrow()
            .get(&participant.entity_id())?
            .registration
            .clone();
        let content_key_resolver = participant.read(cx).content_key_resolver.clone();
        let to_endpoint = |point: Point<Pixels>| {
            let content_point = point - registration.bounds.origin - registration.scroll_offset;
            SelectionEndpoint {
                participant: Some(participant.downgrade()),
                point: content_point,
                inside: true,
                inside_text: true,
                content_key: None,
                content_key_resolver: content_key_resolver
                    .clone()
                    .map(|resolver| (resolver, in_row(content_point))),
            }
        };
        Some(SelectionUnit {
            click_count,
            start: to_endpoint(start.origin),
            end: to_endpoint(end.origin),
            row_heights: (start.size.height, end.size.height),
        })
    }

    /// Keeps the gesture of the click that selected `unit` going: a drag
    /// from it, until the button is released, and a shift-click after it
    /// extend the selection by the same unit.
    fn hold_unit(&mut self, unit: SelectionUnit, cx: &mut App) {
        self.unit = Some(unit);
        self.unit_keys.take();
        self.is_selecting = true;
        self.publish_snapshots(cx);
    }

    /// Moves the cursor to the edge of the unit at `position`, which
    /// `endpoint` hit, and the anchor to the far edge of `unit`. A pointer
    /// over no text moves the cursor to itself, as a plain drag does.
    fn extend_unit(
        &mut self,
        unit: &SelectionUnit,
        position: Point<Pixels>,
        endpoint: SelectionEndpoint,
        cx: &App,
    ) {
        let (start, view) = {
            let participants = self.participants.borrow();
            let id = unit.start.entity_id();
            (
                unit.start.resolve(&participants),
                id.and_then(|id| Some(participants.get(&id)?.bounds())),
            )
        };
        let (Some(start), Some(view)) = (start, view) else {
            self.did_hit_text |= endpoint.inside_text;
            self.cursor = Some(endpoint);
            return;
        };
        // Both ends are in the same participant.
        let end = start + unit.end.point - unit.start.point;
        let (start_height, end_height) = unit.row_heights;
        // In view, the key of an end is resolved again, as the content may
        // have moved since the click. Out of view it is the one from then.
        let [start_key, end_key] = self.unit_keys.get();
        let held = |end: &SelectionEndpoint, y: Pixels, key: Option<TextSelectionContentKey>| {
            let mut end = end.clone();
            if key.is_some() && (y < view.top() || y >= view.bottom()) {
                end.content_key = key;
                end.content_key_resolver = None;
            }
            end
        };
        let before =
            position.y < start.y || (position.y < start.y + start_height && position.x < start.x);
        let after = position.y >= end.y + end_height || (position.y >= end.y && position.x > end.x);
        if !before && !after {
            // A participant's own multi-click selection stands until the
            // pointer leaves it.
            if self.anchor.is_some() {
                self.anchor = Some(held(&unit.start, start.y, start_key));
                self.cursor = Some(held(&unit.end, end.y, end_key));
                self.did_hit_text = true;
            }
            return;
        }
        let (edge, anchor) = if before {
            (SelectionEdge::Start, held(&unit.end, end.y, end_key))
        } else {
            (SelectionEdge::End, held(&unit.start, start.y, start_key))
        };
        let cursor = Self::unit_edge_at(&endpoint, position, unit.click_count, edge, cx);
        self.anchor = Some(anchor);
        self.cursor = Some(cursor.unwrap_or(endpoint));
        self.did_hit_text = true;
    }

    /// `endpoint`, hit at `position`, moved to the `edge` of the word or line
    /// under the pointer.
    fn unit_edge_at(
        endpoint: &SelectionEndpoint,
        position: Point<Pixels>,
        click_count: usize,
        edge: SelectionEdge,
        cx: &App,
    ) -> Option<SelectionEndpoint> {
        if !endpoint.inside {
            return None;
        }
        let participant = endpoint.participant.as_ref()?.upgrade()?;
        let runs = participant.read(cx).runs.borrow();
        let run = runs.iter().find(|run| run.bounds.contains(&position))?;
        if run.text.len() != run.layout.len() {
            return None;
        }
        // Past the end of a row, the pointer takes the character closest to it.
        let offset = run
            .layout
            .index_for_position(position)
            .unwrap_or_else(|closest| closest);
        let (start, end) = unit_carets(run, offset, click_count)?;
        let caret = match edge {
            SelectionEdge::Start => start,
            SelectionEdge::End => end,
        };
        Some(endpoint.moved(caret.origin - position))
    }

    #[cfg(test)]
    fn update_in_window_with_active_drag(
        &mut self,
        position: Point<Pixels>,
        active_drag: bool,
        window: &Window,
        cx: &mut App,
    ) {
        if !active_drag {
            self.update_impl(position, Some(window), cx);
        }
    }

    fn begin_impl(
        &mut self,
        position: Point<Pixels>,
        extend: bool,
        already_prepared: bool,
        window: Option<&mut Window>,
        cx: &mut App,
    ) {
        GlobalState::init(cx);
        if GlobalState::is_text_selection_suppressed(cx) {
            self.pending_extension_anchor = None;
            return;
        }
        let previous_anchor = extend
            .then(|| {
                self.pending_extension_anchor
                    .take()
                    .or_else(|| self.anchor.clone())
            })
            .flatten()
            .filter(|anchor| anchor.resolve(&self.participants.borrow()).is_some());
        if !extend && !already_prepared {
            self.clear(cx);
        }
        let (endpoint, containment) = self.press_endpoint(position, window.as_deref(), cx);
        let focus_participant = endpoint
            .inside
            .then(|| endpoint.participant.clone())
            .flatten();
        // A shift-click extends only within the containment it lands in.
        let previous_anchor = previous_anchor
            .filter(|anchor| self.containment_of(anchor).as_ref() == Some(&containment));
        // Nor by the unit of a double or triple click there.
        if self.unit.as_ref().is_some_and(|unit| {
            self.containment_of(&unit.start)
                .is_some_and(|unit_containment| unit_containment != containment)
        }) {
            self.unit = None;
        }
        let anchor = previous_anchor.unwrap_or_else(|| endpoint.clone());
        self.anchor = Some(anchor.clone());
        self.cursor = Some(endpoint.clone());
        self.drag_containment = Some(containment);
        self.did_hit_text = anchor.inside_text || endpoint.inside_text;
        self.is_selecting = true;
        // A shift-click after a double or triple click extends by its unit.
        if let Some(unit) = extend.then(|| self.unit.clone()).flatten() {
            self.extend_unit(&unit, position, endpoint, cx);
        }
        if let Some(participant) = focus_participant.and_then(|participant| participant.upgrade()) {
            if let Some(window) = window {
                participant.update(cx, |state, cx| state.focus(window, cx));
            }
        }
        self.publish_snapshots(cx);
    }

    fn update_impl(&mut self, position: Point<Pixels>, window: Option<&Window>, cx: &mut App) {
        if !self.is_selecting {
            return;
        }
        let containment = self.drag_containment.clone().or_else(|| {
            self.anchor
                .as_ref()
                .and_then(|anchor| self.containment_of(anchor))
        });
        let endpoint = self.endpoint(position, window, containment.as_ref(), cx);
        match self.unit.clone() {
            Some(unit) => self.extend_unit(&unit, position, endpoint, cx),
            None => {
                self.did_hit_text |= endpoint.inside_text;
                self.cursor = Some(endpoint);
            }
        }
        if window.is_none() {
            self.update_participant_auto_scroll(position, cx);
        }
        self.publish_snapshots(cx);
    }

    /// The participant under `position`, or the nearest one before it. With
    /// `within`, only participants in that containment count.
    ///
    /// Off every participant, the nearest one before is on the lowest row
    /// whose top is above `position`: see [`beside_row`].
    fn endpoint(
        &mut self,
        position: Point<Pixels>,
        window: Option<&Window>,
        within: Option<&Containment>,
        cx: &App,
    ) -> SelectionEndpoint {
        self.prune_dead_participants();
        let mut hit: Option<(ParticipantRegistration, f32)> = None;
        let mut predecessor: Option<ParticipantRegistration> = None;
        let mut first: Option<ParticipantRegistration> = None;

        let participants = self.participants.borrow();
        // Those that may share a row with `predecessor`, for a pointer off
        // every participant.
        let mut row: SmallVec<[&ParticipantRegistration; 8]> = SmallVec::new();
        for registration in participants.values() {
            if registration.registration.scope != self.active_scope
                || registration.is_scrolled_out()
                || within.is_some_and(|within| registration.registration.containment != *within)
            {
                continue;
            }
            let participant_geometry = &registration.registration;
            let hovered = window.map_or_else(
                || participant_geometry.bounds.contains(&position),
                |window| participant_geometry.hitbox.is_hovered(window),
            );
            if hovered {
                let area = f32::from(participant_geometry.bounds.size.width)
                    * f32::from(participant_geometry.bounds.size.height);
                if hit.as_ref().is_none_or(|(best, best_area)| {
                    area < *best_area
                        || (area == *best_area && registration.document_order < best.document_order)
                }) {
                    hit = Some((registration.clone(), area));
                }
            }
            if participant_geometry.bounds.top() <= position.y {
                if predecessor.as_ref().is_none_or(|best| {
                    participant_geometry.bounds.top() > best.registration.bounds.top()
                        || (participant_geometry.bounds.top() == best.registration.bounds.top()
                            && registration.document_order < best.document_order)
                }) {
                    predecessor = Some(registration.clone());
                }
                // One that ends above the lowest top so far is above its row.
                if hit.is_none()
                    && predecessor.as_ref().is_some_and(|lowest| {
                        participant_geometry.bounds.bottom() >= lowest.registration.bounds.top()
                    })
                {
                    row.push(registration);
                }
            }
            if first.as_ref().is_none_or(|best| {
                participant_geometry.bounds.top() < best.registration.bounds.top()
                    || (participant_geometry.bounds.top() == best.registration.bounds.top()
                        && registration.document_order < best.document_order)
            }) {
                first = Some(registration.clone());
            }
        }
        let predecessor = match (&hit, predecessor) {
            (None, Some(lowest)) => Some(beside_row(&lowest, &row, position).clone()),
            (_, predecessor) => predecessor,
        };

        let selection = hit.map(|(participant, _)| (participant, true)).or_else(|| {
            predecessor
                .or(first)
                .map(|participant| (participant, false))
        });
        match selection {
            Some((participant, inside)) => {
                let registration = participant.registration;
                let participant = participant.participant;
                let point = position - registration.bounds.origin - registration.scroll_offset;
                let content_key_resolver = participant.upgrade().and_then(|participant| {
                    participant
                        .read(cx)
                        .content_key_resolver
                        .clone()
                        .map(|callback| (callback, point))
                });
                SelectionEndpoint {
                    point,
                    participant: Some(participant),
                    inside,
                    inside_text: inside
                        && registration
                            .text_bounds
                            .iter()
                            .any(|bounds| bounds.contains(&position)),
                    content_key: None,
                    content_key_resolver,
                }
            }
            None => SelectionEndpoint {
                participant: None,
                point: position,
                inside: false,
                inside_text: false,
                content_key: None,
                content_key_resolver: None,
            },
        }
    }

    fn publish_snapshots(&mut self, cx: &mut App) {
        self.prune_dead_participants();
        for (participant, snapshot) in self.changed_snapshots(cx) {
            self.draw_changed.get_mut().remove(&participant.entity_id());
            participant.update(cx, |state, cx| state.set_snapshot(snapshot, cx));
        }
        self.keep_selected_participants(cx);
    }

    fn participant_snapshot(&self, id: EntityId) -> Option<TextSelectionSnapshot> {
        let span = self.span()?;
        self.snapshot_in(&span, id, self.participants.borrow().get(&id)?)
    }

    /// What of `span` the participant `id` takes part in.
    fn snapshot_in(
        &self,
        span: &SelectionSpan,
        id: EntityId,
        registration: &ParticipantRegistration,
    ) -> Option<TextSelectionSnapshot> {
        #[cfg(test)]
        self.snapshot_visits.set(self.snapshot_visits.get() + 1);

        if registration.registration.scope != self.active_scope {
            return None;
        }
        let coverage = span.coverage_of(id, registration)?;
        let mut snapshot = span.snapshot;
        snapshot.coverage = coverage;
        if registration.is_scrolled_out() {
            span.project_out_of_view(id, registration, &mut snapshot);
        }
        Some(snapshot)
    }

    fn changed_snapshots(
        &self,
        cx: &App,
    ) -> Vec<(Entity<SelectableTextState>, Option<TextSelectionSnapshot>)> {
        let span = self.span();
        self.participants
            .borrow()
            .iter()
            .filter_map(|(id, registration)| {
                let participant = registration.participant.upgrade()?;
                let snapshot = span
                    .as_ref()
                    .and_then(|span| self.snapshot_in(span, *id, registration));
                (participant.read(cx).snapshot != snapshot).then_some((participant, snapshot))
            })
            .collect()
    }

    /// The selection with the participants at its ends, the same for every
    /// participant in it.
    fn span(&self) -> Option<SelectionSpan> {
        let snapshot = self.snapshot()?;
        let participants = self.participants.borrow();
        let end = |endpoint: &Option<SelectionEndpoint>| {
            let endpoint = endpoint.as_ref()?;
            let id = endpoint.entity_id()?;
            let point = endpoint.resolve(&participants)?;
            Some(SpanEnd::new(id, endpoint, point, participants.get(&id)?))
        };
        let anchor = end(&self.anchor)?;
        let containment = participants
            .get(&anchor.id)?
            .registration
            .containment
            .clone();
        Some(SelectionSpan {
            snapshot,
            anchor,
            cursor: end(&self.cursor)?,
            containment,
        })
    }

    fn update_auto_scroll(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // A finished gesture keeps its anchor for shift-click extension; only
        // a live drag may scroll.
        if !self.is_selecting {
            return;
        }
        let Some((_, registration)) = self.anchor_registration() else {
            return;
        };
        // Exactly one writer per drag: a participant that scrolls its own
        // content is notified directly; anything else gets a synthetic wheel.
        if registration.self_scroll {
            self.auto_scroll.stop();
            self.update_participant_auto_scroll(position, cx);
            return;
        }
        // Keeps the synthesized wheel event hit-testing inside the viewport.
        const HIT_TEST_INSET: Pixels = px(1.);
        // No text is hidden in either direction, or the viewport leaves an
        // empty clamp range below — stop.
        let Some(visible_bounds) = self.auto_scroll_viewport(&registration).filter(|bounds| {
            bounds.size.width >= HIT_TEST_INSET * 2. && bounds.size.height >= HIT_TEST_INSET * 2.
        }) else {
            self.stop_anchor_auto_scroll(cx);
            return;
        };
        let delta = AutoScroll::compute_delta(position.y, visible_bounds);
        let event_position = point(
            position.x.clamp(
                visible_bounds.left() + HIT_TEST_INSET,
                visible_bounds.right() - HIT_TEST_INSET,
            ),
            position.y.clamp(
                visible_bounds.top() + HIT_TEST_INSET,
                visible_bounds.bottom() - HIT_TEST_INSET,
            ),
        );
        self.auto_scroll.last_drag_position = Some(event_position);
        self.auto_scroll_stall = (None, 0);
        let window = window.window_handle();
        self.auto_scroll.set(delta, cx, move |delta, state, cx| {
            let Some(position) = state.auto_scroll.last_drag_position else {
                return;
            };
            // Hold off once the container has shown, over a few ticks, that
            // it has nowhere left to go; the next move of the finger asks
            // again.
            const STALLED_TICKS: u8 = 3;
            let geometry = state
                .anchor_registration()
                .map(|(participant, registration)| {
                    let bounds = state
                        .participants
                        .borrow()
                        .get(&participant.entity_id())
                        .map_or(registration.bounds, ParticipantRegistration::bounds);
                    (bounds, registration.scroll_offset)
                });
            let (last, stalled) = &mut state.auto_scroll_stall;
            if *last == geometry {
                *stalled = stalled.saturating_add(1);
                if *stalled >= STALLED_TICKS {
                    return;
                }
            } else {
                *last = geometry;
                *stalled = 0;
            }
            let window = window;
            cx.defer(move |cx| {
                _ = window.update(cx, |_, window, cx| {
                    window.dispatch_event(
                        ScrollEvent {
                            position,
                            delta: ScrollDelta::Pixels(point(px(0.), -delta)),
                            ..Default::default()
                        }
                        .to_platform_input(),
                        cx,
                    );
                });
            });
        });
    }

    /// The viewport a drag scrolls: between the nearest edges above and below
    /// `anchor` that cut selectable text off. A clip that hides no text, such as
    /// a rounded card around the anchor, is not an edge. A side with no hidden
    /// text has no edge, so the pointer never reaches it and nothing scrolls
    /// that way. `None` when no text is hidden at all.
    ///
    /// The edges stay where they are while the content scrolls, so a drag keeps
    /// scrolling the same region after the anchor has moved out of view.
    fn auto_scroll_viewport(&self, anchor: &TextSelectionRegistration) -> Option<Bounds<Pixels>> {
        // Farther than any pointer position, for a side with no edge.
        const NO_EDGE: Pixels = px(1e7);
        let anchor_mask = anchor.hitbox.content_mask.bounds;
        let mut top = None::<Pixels>;
        let mut bottom = None::<Pixels>;
        for participant in self.participants.borrow().values() {
            let registration = &participant.registration;
            if registration.scope != self.active_scope
                || registration.containment != anchor.containment
            {
                continue;
            }
            let mask = participant.viewport();
            let bounds = participant.bounds();
            if bounds.top() < mask.top() && mask.top() <= anchor_mask.top() {
                top = Some(top.map_or(mask.top(), |top| top.max(mask.top())));
            }
            if bounds.bottom() > mask.bottom() && mask.bottom() >= anchor_mask.bottom() {
                bottom = Some(bottom.map_or(mask.bottom(), |bottom| bottom.min(mask.bottom())));
            }
        }
        if top.is_none() && bottom.is_none() {
            return None;
        }
        Some(Bounds::from_corners(
            point(anchor_mask.left(), top.unwrap_or(-NO_EDGE)),
            point(anchor_mask.right(), bottom.unwrap_or(NO_EDGE)),
        ))
    }

    /// Drives the anchor participant's own scrolling, measured against the
    /// visible portion of the participant's element bounds.
    fn update_participant_auto_scroll(&self, position: Point<Pixels>, cx: &mut App) {
        let Some((participant, registration)) = self.anchor_registration() else {
            return;
        };
        let visible_bounds = registration
            .bounds
            .intersect(&registration.hitbox.content_mask.bounds);
        let delta = if visible_bounds.size.width > px(0.) && visible_bounds.size.height > px(0.) {
            AutoScroll::compute_delta(position.y, visible_bounds)
        } else {
            None
        };
        participant.update(cx, |state, cx| state.set_auto_scroll(delta, cx));
    }

    fn stop_anchor_auto_scroll(&mut self, cx: &mut App) {
        self.auto_scroll.stop();
        let Some(participant) = self.anchor_participant() else {
            return;
        };
        participant.update(cx, |state, cx| state.set_auto_scroll(None, cx));
    }

    /// The live participant owning the anchor of the current gesture.
    fn anchor_participant(&self) -> Option<Entity<SelectableTextState>> {
        self.anchor
            .as_ref()
            .filter(|anchor| anchor.inside)?
            .participant
            .as_ref()?
            .upgrade()
    }

    /// The anchor participant together with its current frame registration.
    fn anchor_registration(
        &self,
    ) -> Option<(Entity<SelectableTextState>, Rc<TextSelectionRegistration>)> {
        let participant = self.anchor_participant()?;
        let registration = self
            .participants
            .borrow()
            .get(&participant.entity_id())?
            .clone();
        Some((participant, registration.registration))
    }

    /// The containment of the participant `endpoint` lies in, `None` when no
    /// participant registered this frame holds it.
    fn containment_of(&self, endpoint: &SelectionEndpoint) -> Option<Containment> {
        let id = endpoint.entity_id()?;
        let participants = self.participants.borrow();
        Some(participants.get(&id)?.registration.containment.clone())
    }

    /// Where a press at `position` anchors, and the containment its drag
    /// stays in. A press on a participant takes that participant's
    /// containment, even where its text overflows the marked element. One
    /// on blank space takes the innermost marked element under it, so the
    /// fallback to a nearby participant never crosses into another region.
    fn press_endpoint(
        &mut self,
        position: Point<Pixels>,
        window: Option<&Window>,
        cx: &App,
    ) -> (SelectionEndpoint, Containment) {
        let hit = self.endpoint(position, window, None, cx);
        if self.containment_regions.is_empty() {
            return (hit, None);
        }
        if hit.inside
            && let Some(containment) = self.containment_of(&hit)
        {
            return (hit, containment);
        }
        let containment = self.containment_at(position, window);
        let endpoint = self.endpoint(position, window, Some(&containment), cx);
        (endpoint, containment)
    }

    /// The innermost element marked with
    /// [`crate::ElementExt::contain_text_selection`] at `position`, `None`
    /// outside every one. Without a window, by bounds alone (tests).
    fn containment_at(&self, position: Point<Pixels>, window: Option<&Window>) -> Containment {
        if self.containment_regions.is_empty() {
            return None;
        }
        self.containment_regions
            .iter()
            .filter(|(_, region)| {
                region.hitbox.bounds.contains(&position)
                    && window.is_none_or(|window| region.hitbox.is_hovered_at(position, window))
            })
            .max_by_key(|(_, region)| (region.depth, region.drawn))
            .map(|(id, _)| id.clone())
    }

    fn prune_dead_participants(&mut self) {
        self.participants
            .get_mut()
            .retain(|_, registration| registration.participant.upgrade().is_some());
    }
}

#[derive(Default)]
/// Non-owning window locator; retained [`TextSelection`] element state owns
/// each live selection entity.
struct SelectionStateRegistry(HashMap<gpui::WindowId, WeakEntity<WindowSelectionState>>);

impl Global for SelectionStateRegistry {}

#[derive(Default)]
struct PendingTextSelectionScopes(HashMap<gpui::WindowId, TextSelectionScopeId>);

impl Global for PendingTextSelectionScopes {}

/// The element marked with [`crate::ElementExt::contain_text_selection`] that
/// a participant was painted in, `None` outside any.
type Containment = Option<GlobalElementId>;

/// Where an element marked with [`crate::ElementExt::contain_text_selection`]
/// was last drawn.
struct ContainmentRegion {
    hitbox: Hitbox,
    /// How many such elements enclose it.
    depth: usize,
    /// When it was drawn: of two overlapping regions at the same depth, the
    /// later is on top.
    drawn: u64,
}

/// What an element marks the participants painted inside it with.
#[derive(Clone)]
enum TextSelectionMark {
    Scope(TextSelectionScopeId),
    Containment(GlobalElementId),
}

#[derive(Default)]
struct TextSelectionScopeStacks(HashMap<gpui::WindowId, Vec<TextSelectionMark>>);

impl Global for TextSelectionScopeStacks {}

fn push_text_selection_mark(window_id: gpui::WindowId, mark: TextSelectionMark, cx: &mut App) {
    if !cx.has_global::<TextSelectionScopeStacks>() {
        cx.set_global(TextSelectionScopeStacks::default());
    }
    cx.global_mut::<TextSelectionScopeStacks>()
        .0
        .entry(window_id)
        .or_default()
        .push(mark);
}

fn pop_text_selection_mark(window_id: gpui::WindowId, cx: &mut App) {
    let stacks = &mut cx.global_mut::<TextSelectionScopeStacks>().0;
    let remove_stack = stacks.get_mut(&window_id).is_some_and(|stack| {
        stack.pop();
        stack.is_empty()
    });
    if remove_stack {
        stacks.remove(&window_id);
    }
}

fn current_text_selection_scope(
    window_id: gpui::WindowId,
    cx: &App,
) -> Option<TextSelectionScopeId> {
    cx.has_global::<TextSelectionScopeStacks>()
        .then(|| {
            cx.global::<TextSelectionScopeStacks>()
                .0
                .get(&window_id)
                .and_then(|stack| {
                    stack.iter().rev().find_map(|mark| match mark {
                        TextSelectionMark::Scope(scope) => Some(*scope),
                        TextSelectionMark::Containment(_) => None,
                    })
                })
        })
        .flatten()
}

/// How many elements marked with [`crate::ElementExt::contain_text_selection`]
/// enclose the element being drawn.
fn text_selection_containment_depth(window_id: gpui::WindowId, cx: &App) -> usize {
    cx.try_global::<TextSelectionScopeStacks>()
        .and_then(|stacks| stacks.0.get(&window_id))
        .map_or(0, |stack| {
            stack
                .iter()
                .filter(|mark| matches!(mark, TextSelectionMark::Containment(_)))
                .count()
        })
}

fn current_text_selection_containment(
    window_id: gpui::WindowId,
    cx: &App,
) -> Option<GlobalElementId> {
    cx.has_global::<TextSelectionScopeStacks>()
        .then(|| {
            cx.global::<TextSelectionScopeStacks>()
                .0
                .get(&window_id)
                .and_then(|stack| {
                    stack.iter().rev().find_map(|mark| match mark {
                        TextSelectionMark::Containment(id) => Some(id.clone()),
                        TextSelectionMark::Scope(_) => None,
                    })
                })
        })
        .flatten()
}

fn with_text_selection_scope<T>(
    window_id: gpui::WindowId,
    scope: TextSelectionScopeId,
    cx: &mut App,
    callback: impl FnOnce(&mut App) -> T,
) -> T {
    with_text_selection_mark(window_id, TextSelectionMark::Scope(scope), cx, callback)
}

fn with_text_selection_mark<T>(
    window_id: gpui::WindowId,
    mark: TextSelectionMark,
    cx: &mut App,
    callback: impl FnOnce(&mut App) -> T,
) -> T {
    push_text_selection_mark(window_id, mark, cx);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(cx)));
    pop_text_selection_mark(window_id, cx);
    match result {
        Ok(result) => result,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

/// Window-level operations for text selection.
pub struct TextSelection;

impl TextSelection {
    /// Returns whether `position` hits selectable text in the active scope.
    ///
    /// Uses the current frame's registered text geometry and hitboxes without
    /// starting or changing a selection. Blank space and text outside the active
    /// selection scope do not match. A containing control can yield a long press
    /// to the window's text selection before claiming the gesture itself.
    /// Call during pointer dispatch with the event's position, so the hitboxes
    /// reflect the point being queried. Touch-selection controls and the
    /// elements marked with [`crate::ElementExt::keep_text_selection`] do not
    /// match.
    pub fn is_selectable_at(position: Point<Pixels>, window: &Window, cx: &mut App) -> bool {
        live_text_selection_state(window, cx).is_some_and(|state| {
            state.update(cx, |state, cx| {
                !state.keeps_selection_at(position, window)
                    && state.endpoint(position, Some(window), None, cx).inside_text
            })
        })
    }

    /// Returns the currently selected text in logical document order.
    pub fn selected_text(window: &mut Window, cx: &mut App) -> String {
        let Some(state) = live_text_selection_state(window, cx) else {
            return String::new();
        };
        let items = state.read(cx).copy_items(cx);
        resolve_copy_items(items, cx)
    }

    /// Returns whether the window has a geometry selection or any participant
    /// has an active participant-local selection such as select-all.
    pub fn has_selection(window: &mut Window, cx: &mut App) -> bool {
        live_text_selection_state(window, cx).is_some_and(|state| state.read(cx).has_selection(cx))
    }

    /// Clears window selection and every participant's local selection.
    pub fn clear(window: &mut Window, cx: &mut App) {
        if let Some(state) = live_text_selection_state(window, cx) {
            let handlers = state.update(cx, |state, cx| state.clear_state(cx));
            dispatch_clear_handlers(handlers, cx);
        }
    }

    /// Clears selection for a known window identifier.
    ///
    /// Prefer [`Self::clear`] when a window reference is available. This
    /// narrow entry point supports hosts retiring deprecated window wrappers.
    pub fn clear_for_window(window_id: gpui::WindowId, cx: &mut App) {
        clear_window_text_selection(window_id, cx);
    }

    /// Ends the current drag while leaving its selection visible.
    pub fn end(window: &mut Window, cx: &mut App) {
        if let Some(state) = live_text_selection_state(window, cx) {
            state.update(cx, |state, cx| state.end(cx));
        }
    }

    /// Calls `callback` whenever the touch selection changes: it appears, its
    /// handles move, its menu opens or closes, or it goes away. Whoever draws
    /// the handles and the menu re-renders from here.
    pub fn observe_touch_selection(
        window: &Window,
        cx: &mut App,
        callback: impl Fn(&mut App) + 'static,
    ) -> Subscription {
        let state = WindowSelectionState::acquire(window.window_handle().window_id(), cx);
        cx.observe(&state, move |_, cx| callback(cx))
    }

    /// Returns the selection a long press made, laid out for its handles and
    /// edit menu, or `None` when the selection was made with a pointer.
    pub fn touch_selection(window: &Window, cx: &App) -> Option<TouchSelectionSnapshot> {
        WindowSelectionState::existing(window, cx)?
            .read(cx)
            .touch_selection()
    }

    /// Records where a touch handle or the edit menu is painted this frame, so
    /// that pressing it does not clear the selection it belongs to. Call from
    /// paint, every frame the surface is shown.
    pub fn register_touch_ui(bounds: Bounds<Pixels>, window: &Window, cx: &mut App) {
        if let Some(state) = WindowSelectionState::existing(window, cx) {
            state.update(cx, |state, _| state.register_touch_ui(bounds));
        }
    }

    /// Closes the edit menu and keeps the selection with its handles.
    pub fn close_edit_menu(window: &mut Window, cx: &mut App) {
        if let Some(state) = live_text_selection_state(window, cx) {
            state.update(cx, |state, cx| state.close_edit_menu(cx));
        }
    }

    /// Selects all of the text the touch selection started in, keeping the
    /// handles and the edit menu over the result.
    pub fn select_all(window: &mut Window, cx: &mut App) {
        if let Some(state) = live_text_selection_state(window, cx) {
            state.update(cx, |state, cx| state.select_all_touched(cx));
        }
    }

    /// Starts dragging one end of the touch selection from `finger`. The other
    /// end stays; the menu closes until [`Self::end_edge_drag`].
    pub fn begin_edge_drag(
        edge: SelectionEdge,
        finger: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(state) = live_text_selection_state(window, cx) {
            state.update(cx, |state, cx| {
                state.begin_edge_drag(edge, finger, window, cx)
            });
            WindowSelectionState::resolve_content_keys(&state, cx);
        }
    }

    /// Moves the dragged end to the text under `finger`.
    pub fn update_edge_drag(finger: Point<Pixels>, window: &mut Window, cx: &mut App) {
        if let Some(state) = live_text_selection_state(window, cx) {
            state.update(cx, |state, cx| state.update_edge_drag(finger, window, cx));
            WindowSelectionState::resolve_content_keys(&state, cx);
        }
    }

    /// Ends the handle drag and reopens the edit menu over the result.
    pub fn end_edge_drag(window: &mut Window, cx: &mut App) {
        if let Some(state) = live_text_selection_state(window, cx) {
            state.update(cx, |state, cx| state.end_edge_drag(cx));
        }
    }

    /// Activates the opaque selection scope for this window.
    pub fn activate_scope(scope: TextSelectionScopeId, window: &mut Window, cx: &mut App) {
        let Some(state) = WindowSelectionState::existing(window, cx) else {
            if !cx.has_global::<PendingTextSelectionScopes>() {
                cx.set_global(PendingTextSelectionScopes::default());
            }
            cx.global_mut::<PendingTextSelectionScopes>()
                .0
                .insert(window.window_handle().window_id(), scope);
            return;
        };
        if state.read(cx).active_scope == scope {
            return;
        }
        let handlers = state.update(cx, |state, cx| state.set_active_scope_state(scope, cx));
        dispatch_clear_handlers(handlers, cx);
    }
}

/// A zero-sized root layer which enables text selection for a window.
///
/// Mount one as the root's first child. Its stable `"window-text-selection"`
/// element identity retains the window-local selection entity across frames.
pub struct TextSelectionLayer;

pub(crate) fn keep_text_selection(id: ElementId) -> impl IntoElement {
    KeepTextSelection { id }
}

/// Covers its parent with a hitbox where a press keeps the selection.
struct KeepTextSelection {
    id: ElementId,
}

impl Element for KeepTextSelection {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // Without an inset, an absolute child starts after the padding but is
        // still sized to the padding box, overhanging the far edges.
        let mut style = Style::default();
        style.position = gpui::Position::Absolute;
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        style.size = gpui::size(gpui::relative(1.).into(), gpui::relative(1.).into());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // `Normal`: the element under it is still hovered and clicked.
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        if let (Some(id), Some(state)) = (id, WindowSelectionState::existing(window, cx)) {
            state.update(cx, |state, _| {
                state.keep_regions.insert(id.clone(), hitbox);
            });
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

pub(crate) fn text_selection_scope(
    scope: TextSelectionScopeId,
    element: impl IntoElement,
) -> impl IntoElement {
    TextSelectionScopeMarker {
        scope,
        element: element.into_element(),
    }
}

pub(crate) fn contain_text_selection(id: ElementId, element: impl IntoElement) -> impl IntoElement {
    TextSelectionContainment {
        id,
        element: element.into_any_element(),
    }
}

/// Keeps a selection that starts in its subtree inside it, and one that starts
/// outside out of it. Its global id tells the subtrees apart from frame to
/// frame; its hitbox tells which one a press on blank space is in.
struct TextSelectionContainment {
    id: ElementId,
    element: AnyElement,
}

impl Element for TextSelectionContainment {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id = self.with_mark(id, window, cx, |element, window, cx| {
            element.request_layout(window, cx)
        });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let window_id = window.window_handle().window_id();
        let depth = text_selection_containment_depth(window_id, cx);
        self.with_mark(id, window, cx, |element, window, cx| {
            element.prepaint(window, cx)
        });
        // Above its children, so that one which occludes the content under
        // it does not hide the region; `Normal`, so that they are still
        // hovered and clicked. An overlay drawn later still covers it.
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        if let (Some(id), Some(state)) = (id, WindowSelectionState::existing(window, cx)) {
            state.update(cx, |state, _| {
                state.containment_draws += 1;
                let region = ContainmentRegion {
                    hitbox,
                    depth,
                    drawn: state.containment_draws,
                };
                state.containment_regions.insert(id.clone(), region);
            });
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.with_mark(id, window, cx, |element, window, cx| {
            element.paint(window, cx)
        });
    }
}

impl TextSelectionContainment {
    fn with_mark<T>(
        &mut self,
        id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
        callback: impl FnOnce(&mut AnyElement, &mut Window, &mut App) -> T,
    ) -> T {
        let id = id
            .expect("contain_text_selection has an element id")
            .clone();
        let window_id = window.window_handle().window_id();
        let element = &mut self.element;
        with_text_selection_mark(window_id, TextSelectionMark::Containment(id), cx, |cx| {
            callback(element, window, cx)
        })
    }
}

struct TextSelectionScopeMarker<E> {
    scope: TextSelectionScopeId,
    element: E,
}

impl<E: Element> Element for TextSelectionScopeMarker<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.element.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let window_id = window.window_handle().window_id();
        with_text_selection_scope(window_id, self.scope, cx, |cx| {
            self.element.request_layout(id, inspector_id, window, cx)
        })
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
        let window_id = window.window_handle().window_id();
        with_text_selection_scope(window_id, self.scope, cx, |cx| {
            self.element
                .prepaint(id, inspector_id, bounds, request_layout, window, cx)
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
        let window_id = window.window_handle().window_id();
        with_text_selection_scope(window_id, self.scope, cx, |cx| {
            self.element.paint(
                id,
                inspector_id,
                bounds,
                request_layout,
                prepaint,
                window,
                cx,
            );
        });
    }
}

#[doc(hidden)]
pub struct TextSelectionLayerPrepaintState(Entity<WindowSelectionState>);

impl Element for TextSelectionLayer {
    type RequestLayoutState = ();
    type PrepaintState = TextSelectionLayerPrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some("window-text-selection".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        GlobalState::init(cx);
        let state = retain_text_selection_state(global_id, window, cx);
        state.read(cx).note_scroll_frame(cx);
        state.read(cx).layer_painted.set(true);
        // The handles and the menu register again as they paint this frame.
        if state.read(cx).touch.painted_any() {
            state.update(cx, |state, _| state.touch.begin_frame());
        }
        TextSelectionLayerPrepaintState(state)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        paint_text_selection(&state.0, window, cx);
    }
}

fn retain_text_selection_state(
    global_id: Option<&GlobalElementId>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<WindowSelectionState> {
    let window_id = window.window_handle().window_id();
    let state = window.with_element_state::<Entity<WindowSelectionState>, _>(
        global_id.expect("TextSelection has a stable element id"),
        |retained, _| {
            let state = retained.unwrap_or_else(|| WindowSelectionState::acquire(window_id, cx));
            (state.clone(), state)
        },
    );
    // Registered once: writing the global again every frame would change it,
    // and every view that reads it, on every frame.
    let registered = cx.has_global::<SelectionStateRegistry>()
        && cx
            .global::<SelectionStateRegistry>()
            .0
            .get(&window_id)
            .is_some_and(|registered| registered.entity_id() == state.entity_id());
    if !registered {
        if !cx.has_global::<SelectionStateRegistry>() {
            cx.set_global(SelectionStateRegistry::default());
        }
        cx.global_mut::<SelectionStateRegistry>()
            .0
            .insert(window_id, state.downgrade());
    }
    // Updated only to subscribe, once: an update while the window draws marks
    // the state every selectable text reads as written, so a retained view or
    // a scroll layer's rows (GPUI Fast) would draw again on every frame.
    if !state.read(cx).mouse_lifecycle.is_empty() {
        return state;
    }
    state.update(cx, |state, cx| {
        if state.mouse_lifecycle.is_empty() {
            state.mouse_lifecycle = vec![
                observe_window_frame(window, cx, |state, cx| state.end(cx)),
                cx.observe_window_activation(window, |state, window, cx| {
                    if !window.is_window_active() {
                        state.end(cx);
                    }
                }),
            ];
        }
    });
    state
}

fn schedule_selection_frame(
    state: &Entity<WindowSelectionState>,
    window: &mut Window,
    cx: &mut App,
) {
    if state.read(cx).schedule_finish_frame() {
        let state = state.downgrade();
        window.defer(cx, move |window, cx| {
            let Some(state) = state.upgrade() else {
                return;
            };
            let mut stale = state
                .read(cx)
                .stale_participants(state.read(cx).layer_painted.get());
            let followed = state.read(cx).follow_scrolled_out(&mut stale, cx);
            // Retiring an endpoint is a real selection change. Ordinary
            // frame publication does not write the shared window entity.
            let mut handlers = if followed.lost || state.read(cx).endpoint_departed(&stale) {
                state.update(cx, |state, cx| state.clear_state(cx))
            } else {
                if !followed.returned.is_empty() {
                    state.update(cx, |state, cx| state.adopt_returned(followed.returned, cx));
                }
                Vec::new()
            };
            let departed = state.read(cx).remove_stale_participants(stale);
            handlers.extend(clear_departed_participants(departed, cx));
            let refresh_order = state.read(cx).finish_registrations();
            let mut changes = state
                .read(cx)
                .changed_snapshots(cx)
                .into_iter()
                .map(|(participant, snapshot)| (participant.entity_id(), (participant, snapshot)))
                .collect::<HashMap<_, _>>();
            let drawn = std::mem::take(&mut *state.read(cx).draw_changed.borrow_mut());
            for (id, participant) in drawn {
                if let Some(participant) = participant.upgrade() {
                    changes.entry(id).or_insert_with(|| {
                        let snapshot = participant.read(cx).snapshot;
                        (participant, snapshot)
                    });
                }
            }
            for (_, (participant, snapshot)) in changes {
                participant.update(cx, |participant, cx| {
                    participant.set_snapshot_quietly(snapshot);
                    cx.emit(TextSelectionEvent::SelectionChanged(snapshot));
                });
            }
            state.read(cx).keep_selected_participants(cx);
            dispatch_clear_handlers(handlers, cx);
            if refresh_order {
                // GPUI does not expose the position of a replayed subtree in
                // paint order. Recover it once after an incomplete topology
                // change, not on ordinary partial selection redraws.
                window.refresh();
            }
            if state.read(cx).touch_edges_moved.replace(false) {
                state.update(cx, |state, cx| state.touch_changed(cx));
            }
            // Direct participant scrolling produces no wheel event. Refresh
            // the held cursor after paint registers the new scroll geometry.
            if state.read(cx).refresh_held_cursor.replace(false) && state.read(cx).is_selecting {
                state.update(cx, |state, cx| {
                    // A handle drag holds the finger off the text; keep the
                    // same offset, or the cursor would hop between the two.
                    let position = window.mouse_position();
                    let position = state
                        .touch
                        .drag
                        .map_or(position, |drag| drag.text_position(position));
                    state.update_in_window(position, window, cx);
                });
                WindowSelectionState::resolve_content_keys(&state, cx);
            }
        });
    }
}

fn press_is_in_viewport(position: Point<Pixels>, window: &Window) -> bool {
    Bounds::new(Point::default(), window.viewport_size()).contains(&position)
}

fn paint_text_selection(state: &Entity<WindowSelectionState>, window: &mut Window, cx: &mut App) {
    schedule_selection_frame(state, window, cx);

    let mouse_down_state = state.downgrade();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if event.button != MouseButton::Left {
            return;
        }
        // Windows reports presses on the native title bar and resize frame
        // in client coordinates outside the viewport. Those start a window
        // move or resize, never a text selection, and must not clear one.
        if !press_is_in_viewport(event.position, window) {
            return;
        }
        let Some(state) = mouse_down_state.upgrade() else {
            return;
        };
        // A press on a handle, the edit menu or a control acts on the
        // selection; it must not clear it.
        if state.read(cx).keeps_selection_at(event.position, window) {
            return;
        }
        if phase.capture() {
            GlobalState::init(cx);
            GlobalState::reset_text_selection_suppression(cx);
            let handlers = state.update(cx, |state, cx| {
                if state.mouse_down_prepared {
                    return Vec::new();
                }
                state.mouse_down_prepared = true;
                state.prepare_for_mouse_down(event.click_count == 1 && event.modifiers.shift, cx)
            });
            dispatch_clear_handlers(handlers, cx);

            // Selection layers share this latch for one dispatch. A release
            // may be stopped by a child or occur outside the window.
            let latch = state.downgrade();
            cx.defer(move |cx| {
                if let Some(state) = latch.upgrade() {
                    state.update(cx, |state, _| state.mouse_down_prepared = false);
                }
            });
        } else if event.click_count == 1 {
            if GlobalState::is_text_selection_suppressed(cx) {
                state.update(cx, |state, _| state.pending_extension_anchor = None);
                return;
            }
            state.update(cx, |state, cx| {
                if !state.is_selecting {
                    state.begin_in_window(event.position, event.modifiers.shift, window, cx)
                }
            });
            WindowSelectionState::resolve_content_keys(&state, cx);
        } else if event.click_count >= 2 {
            if GlobalState::is_text_selection_suppressed(cx) {
                return;
            }
            let touch = GlobalState::is_touch_press(cx);
            state.update(cx, |state, cx| {
                let unit = state.select_at(event.position, event.click_count, window, cx);
                // A double tap is touch's other way to select a word, and it
                // gets the handles and the menu like a long press does.
                if touch {
                    state.keep_touch_selection(cx);
                } else if let Some(unit) = unit {
                    state.hold_unit(unit, cx);
                }
            });
            WindowSelectionState::resolve_content_keys(&state, cx);
            WindowSelectionState::resolve_unit_keys(&state, cx);
        }
    });

    // Every touch is offered as a drag first; that is how a tap's mouse
    // events are later told apart from a mouse's.
    window.on_mouse_event(move |event: &TouchDragEvent, phase, _, cx| {
        if phase.capture() && event.phase == TouchPhase::Started {
            GlobalState::note_touch(cx);
        }
    });

    // Touch panning remains scrolling until a long press actually hits text.
    // Claiming the gesture keeps subsequent moves out of the pan recognizer.
    let long_press_state = state.downgrade();
    window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
        if !phase.bubble() {
            return;
        }
        let Some(state) = long_press_state.upgrade() else {
            return;
        };
        if event.phase == TouchPhase::Started {
            if window.default_prevented()
                || state
                    .read(cx)
                    .keeps_selection_at(event.start_position, window)
                || !state.update(cx, |state, cx| {
                    state
                        .endpoint(event.start_position, Some(window), None, cx)
                        .inside_text
                })
            {
                return;
            }
            GlobalState::init(cx);
            GlobalState::reset_text_selection_suppression(cx);
            let handlers = state.update(cx, |state, cx| state.prepare_for_mouse_down(false, cx));
            dispatch_clear_handlers(handlers, cx);
            let selected = state.update(cx, |state, cx| {
                state.select_at(event.start_position, 2, window, cx);
                state.anchor.is_some()
            });
            if !selected {
                return;
            }
            window.capture_long_press(&state);
        } else if !window.has_long_press_capture(&state) {
            return;
        } else {
            state.update(cx, |state, cx| match event.phase {
                TouchPhase::Moved => {
                    state.is_selecting = true;
                    state.update_in_window(event.position, window, cx);
                }
                TouchPhase::Ended | TouchPhase::Cancelled => {
                    state.end(cx);
                    // The finger is up; the selection it made gets its
                    // handles and the edit menu.
                    state.keep_touch_selection(cx);
                }
                _ => {}
            });
        }
        window.prevent_default();
        cx.stop_propagation();
        WindowSelectionState::resolve_content_keys(&state, cx);
    });

    // A handle drag in progress follows the finger or the pointer wherever
    // it goes, whether or not the handle it took is laid out this frame.
    let drag_state = state.downgrade();
    window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
        if !phase.bubble() || event.phase == TouchPhase::Started {
            return;
        }
        let Some(state) = drag_state.upgrade() else {
            return;
        };
        if state.read(cx).touch.drag.is_none() {
            return;
        }
        cx.stop_propagation();
        state.update(cx, |state, cx| match event.phase {
            TouchPhase::Moved => state.update_edge_drag(event.position, window, cx),
            _ => state.end_edge_drag(cx),
        });
        WindowSelectionState::resolve_content_keys(&state, cx);
    });
    let drag_state = state.downgrade();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase.bubble()
            && event.pressed_button == Some(MouseButton::Left)
            && let Some(state) = drag_state.upgrade()
            && state.read(cx).touch.drag.is_some()
        {
            state.update(cx, |state, cx| {
                state.update_edge_drag(event.position, window, cx)
            });
            WindowSelectionState::resolve_content_keys(&state, cx);
        }
    });
    let drag_state = state.downgrade();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase.bubble()
            && event.button == MouseButton::Left
            && let Some(state) = drag_state.upgrade()
        {
            state.update(cx, |state, cx| state.end_edge_drag(cx));
        }
    });

    let mouse_move_state = state.downgrade();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase.capture() && event.pressed_button != Some(MouseButton::Left) {
            if let Some(state) = mouse_move_state.upgrade() {
                state.update(cx, |state, cx| state.end(cx));
            }
            return;
        }
        if phase.bubble()
            && event.pressed_button == Some(MouseButton::Left)
            && let Some(state) = mouse_move_state.upgrade()
            // Moving the pointer only moves a selection being made.
            && state.read(cx).is_selecting
        {
            state.update(cx, |state, cx| {
                // A handle drag maps the pointer through the handle's offset;
                // the raw pointer must not fight it.
                if state.touch.drag.is_some() {
                    return;
                }
                state.update_in_window(event.position, window, cx)
            });
            WindowSelectionState::resolve_content_keys(&state, cx);
        }
    });

    let mouse_exit_state = state.downgrade();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase.capture()
            && let Some(state) = mouse_exit_state.upgrade()
        {
            state.update(cx, |state, cx| state.end(cx));
        }
    });

    let mouse_up_state = state.downgrade();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
        // Capture, not bubble: a control under the pointer (a button, a
        // terminal) may stop the release from propagating, and the selection
        // must still end.
        if phase.capture()
            && let Some(state) = mouse_up_state.upgrade()
        {
            state.update(cx, |state, cx| state.end(cx));
        }
    });

    let scroll_state = state.downgrade();
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        let Some(state) = scroll_state.upgrade() else {
            return;
        };
        // On capture, before a scroll container can stop the event: one
        // stretched past its end swallows the whole stream, the lift
        // included, and the menu would never come back.
        if phase.capture() {
            let moves = match event.delta {
                ScrollDelta::Pixels(delta) => delta != Point::default(),
                ScrollDelta::Lines(delta) => delta != Point::default(),
                // GPUI Fast adds other units.
                #[allow(unreachable_patterns)]
                _ => true,
            };
            if moves {
                let now = cx.background_executor().now();
                state.read(cx).scrolled_at.set(Some(now));
            }
            if state.read(cx).touch.active {
                state.update(cx, |state, cx| {
                    state.edit_menu_on_scroll(event.touch_phase, cx)
                });
            }
            return;
        }
        // A scroll only moves a selection being made under the pointer.
        if phase.bubble() && state.read(cx).is_selecting {
            let position = window.mouse_position();
            state.update(cx, |state, cx| {
                // A handle drag holds the finger off the text; keep its offset.
                let position = state
                    .touch
                    .drag
                    .map_or(position, |drag| drag.text_position(position));
                state.update_in_window(position, window, cx)
            });
            WindowSelectionState::resolve_content_keys(&state, cx);
        }
    });
}

fn live_text_selection_state(
    window: &Window,
    cx: &mut App,
) -> Option<Entity<WindowSelectionState>> {
    WindowSelectionState::existing(window, cx)
}

pub(crate) fn clear_window_text_selection(window_id: gpui::WindowId, cx: &mut App) {
    if !cx.has_global::<SelectionStateRegistry>() {
        return;
    }
    let Some(state) = cx
        .global::<SelectionStateRegistry>()
        .0
        .get(&window_id)
        .and_then(WeakEntity::upgrade)
    else {
        return;
    };
    let handlers = state.update(cx, |state, cx| state.clear_state(cx));
    dispatch_clear_handlers(handlers, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ElementExt as _;
    #[cfg(feature = "gpui-fast")]
    use gpui::StatefulInteractiveElement as _;
    use gpui::{
        Bounds, ContentMask, Context, Hitbox, HitboxBehavior, HitboxId, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, SharedString, Styled as _, StyledText,
        TestAppContext, TextLayout, Window, div, point, prelude::FluentBuilder as _, px, size,
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    struct FakeParticipant {
        selection: TextSelectionHandle,
    }

    struct WindowSelectionView {
        selection: TextSelectionHandle,
    }

    struct SelectionElementOnlyView;
    struct ToggleSelectionElementView {
        enabled: bool,
        selection: TextSelectionHandle,
    }

    struct DoubleSelectionElementView {
        selection: TextSelectionHandle,
    }

    struct WindowOwnedSelectionView {
        selection: TextSelectionHandle,
    }

    struct FirstFrameScopedSelectionView {
        selection: TextSelectionHandle,
    }

    struct PlainRunLayoutView {
        texts: Vec<SharedString>,
        layouts: Vec<TextLayout>,
    }

    impl Render for WindowSelectionView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Render for SelectionElementOnlyView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(TextSelectionLayer)
                .child(
                    div()
                        .size_full()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            GlobalState::suppress_text_selection(cx);
                        }),
                )
        }
    }

    impl Render for ToggleSelectionElementView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let selection = self.selection.clone();
            div().when(self.enabled, |this| {
                this.child(TextSelectionLayer)
                    .child(div().size_full().on_prepaint(move |bounds, window, cx| {
                        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                        selection.register(
                            TextSelectionRegistration::new(hitbox, bounds)
                                .with_text_bounds(vec![bounds]),
                            window,
                            cx,
                        );
                    }))
            })
        }
    }

    impl Render for DoubleSelectionElementView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let selection = self.selection.clone();
            div()
                .size_full()
                .child(TextSelectionLayer)
                .child(TextSelectionLayer)
                .on_prepaint(move |bounds, window, cx| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    selection.register(
                        TextSelectionRegistration::new(hitbox, bounds)
                            .with_text_bounds(vec![bounds]),
                        window,
                        cx,
                    );
                })
        }
    }

    struct MouseUpConsumingView {
        selection: TextSelectionHandle,
    }

    impl Render for MouseUpConsumingView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let selection = self.selection.clone();
            div()
                .size_full()
                .child(TextSelectionLayer)
                .child(
                    div()
                        .size_full()
                        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
                .on_prepaint(move |bounds, window, cx| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    selection.register(
                        TextSelectionRegistration::new(hitbox, bounds)
                            .with_text_bounds(vec![bounds]),
                        window,
                        cx,
                    );
                })
        }
    }

    impl Render for WindowOwnedSelectionView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let selection = self.selection.clone();
            div()
                .size_full()
                .child(TextSelectionLayer)
                .child(div().size_full().on_prepaint(move |bounds, window, cx| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    selection.register(
                        TextSelectionRegistration::new(hitbox, bounds)
                            .with_text_bounds(vec![bounds]),
                        window,
                        cx,
                    );
                }))
        }
    }

    impl Render for FirstFrameScopedSelectionView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let scope = TextSelectionScopeId::from_raw(23);
            TextSelection::activate_scope(scope, window, cx);
            let selection = self.selection.clone();

            div().child(TextSelectionLayer).child(
                div()
                    .size_full()
                    .on_prepaint(move |bounds, window, cx| {
                        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                        selection.register(
                            TextSelectionRegistration::new(hitbox, bounds)
                                .with_text_bounds(vec![bounds]),
                            window,
                            cx,
                        );
                    })
                    .text_selection_scope(scope),
            )
        }
    }

    impl Render for PlainRunLayoutView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.layouts.clear();
            let children = self
                .texts
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    let text = StyledText::new(text.clone());
                    self.layouts.push(text.layout().clone());
                    div().absolute().top(px(index as f32 * 40.)).child(text)
                })
                .collect::<Vec<_>>();
            div().size_full().children(children)
        }
    }

    impl FakeParticipant {
        fn new(text: &str, cx: &mut gpui::App) -> Self {
            let selection = TextSelectionHandle::new(text, cx);
            Self { selection }
        }

        fn register(
            &self,
            selection_state: &mut WindowSelectionState,
            y: f32,
            scope: TextSelectionScopeId,
            document_order: u64,
            cx: &mut gpui::App,
        ) {
            let bounds = Bounds::new(point(px(0.), px(y)), size(px(100.), px(10.)));
            selection_state.register_participant(
                self.selection.clone(),
                TextSelectionRegistration::new(
                    Hitbox {
                        id: HitboxId::placeholder(),
                        bounds,
                        content_mask: ContentMask { bounds },
                        behavior: HitboxBehavior::Normal,
                    },
                    bounds,
                )
                .with_scope(scope)
                .with_document_order(document_order)
                .with_text_bounds(vec![bounds]),
                cx,
            );
        }
    }

    fn laid_out_runs(texts: &[&str], cx: &mut TestAppContext) -> Vec<(SharedString, TextLayout)> {
        let texts = texts
            .iter()
            .map(|text| SharedString::from(*text))
            .collect::<Vec<_>>();
        let view = cx.add_window({
            let texts = texts.clone();
            move |_, _| PlainRunLayoutView {
                texts,
                layouts: Vec::new(),
            }
        });
        cx.update_window(*view, |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
        let layouts = cx.update(|cx| view.read(cx).unwrap().layouts.clone());
        texts.into_iter().zip(layouts).collect()
    }

    fn plain_snapshot(anchor: Point<Pixels>, cursor: Point<Pixels>) -> TextSelectionSnapshot {
        TextSelectionSnapshot::new(
            TextSelectionEndpoint::new(None, anchor),
            TextSelectionEndpoint::new(None, cursor),
        )
        .with_window_points(Some(TextSelectionWindowPoints { anchor, cursor }))
    }

    #[gpui::test]
    fn scope_stack_is_cleaned_after_panicking_subtree(cx: &mut TestAppContext) {
        let window_id = {
            let (_, window_cx) = cx.add_window_view(|_, _| SelectionElementOnlyView);
            window_cx.update(|window, _| window.window_handle().window_id())
        };
        let scope = TextSelectionScopeId::from_raw(41);

        cx.update(|cx| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                with_text_selection_scope(window_id, scope, cx, |_| panic!("subtree failed"));
            }));

            assert!(result.is_err());
            assert_eq!(current_text_selection_scope(window_id, cx), None);
        });
    }

    #[gpui::test]
    fn reentrant_scope_from_one_window_does_not_pollute_another(cx: &mut TestAppContext) {
        let first_window_id = {
            let (_, window_cx) = cx.add_window_view(|_, _| SelectionElementOnlyView);
            window_cx.update(|window, _| window.window_handle().window_id())
        };
        let second_window_id = {
            let (_, window_cx) = cx.add_window_view(|_, _| SelectionElementOnlyView);
            window_cx.update(|window, _| window.window_handle().window_id())
        };
        let scope = TextSelectionScopeId::from_raw(42);

        cx.update(|cx| {
            with_text_selection_scope(first_window_id, scope, cx, |cx| {
                assert_eq!(current_text_selection_scope(second_window_id, cx), None);
                assert_eq!(
                    current_text_selection_scope(first_window_id, cx),
                    Some(scope)
                );
            });
        });
    }

    #[gpui::test]
    fn selection_callback_can_reenter_its_selection_state(cx: &mut TestAppContext) {
        let called = Rc::new(Cell::new(false));
        let called_from_callback = called.clone();
        let (selection_state, participant) = cx.update(|cx| {
            let selection_state = cx.new(|_| WindowSelectionState::default());
            let selection_state_for_callback = selection_state.clone();
            let participant = FakeParticipant::new("participant", cx);
            participant
                .selection
                .subscribe(
                    move |event, cx| {
                        if matches!(event, TextSelectionEvent::SelectionChanged(Some(_))) {
                            selection_state_for_callback
                                .update(cx, |_, _| called_from_callback.set(true));
                        }
                    },
                    cx,
                )
                .detach();
            (selection_state, participant)
        });
        cx.run_until_parked();
        cx.update(|cx| {
            selection_state.update(cx, |selection_state, cx| {
                participant.register(selection_state, 0., TextSelectionScopeId::default(), 0, cx);
                selection_state.begin(point(px(1.), px(1.)), false, cx);
                selection_state.update(point(px(20.), px(1.)), cx);
            });
        });
        cx.run_until_parked();
        assert!(called.get());
    }

    #[gpui::test]
    fn selection_events_preserve_snapshot_then_clear_order(cx: &mut TestAppContext) {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let observed_for_callback = observed.clone();
        let selection = cx.update(|cx| {
            let selection = TextSelectionHandle::new("selection", cx);
            selection
                .subscribe(
                    move |event, _| {
                        if let TextSelectionEvent::SelectionChanged(snapshot) = event {
                            observed_for_callback.borrow_mut().push(snapshot.is_some());
                        }
                    },
                    cx,
                )
                .detach();
            selection
        });
        cx.run_until_parked();
        cx.update(|cx| {
            selection.0.update(cx, |state, cx| {
                state.set_snapshot(
                    Some(plain_snapshot(point(px(1.), px(1.)), point(px(8.), px(1.)))),
                    cx,
                );
                state.clear_state(cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(&*observed.borrow(), &[true, false]);
    }

    fn text_run(order: u64, text: SharedString, layout: TextLayout) -> TextSelectionRun {
        let bounds = layout.bounds();
        TextSelectionRun::new(text, layout, bounds).with_document_order(order)
    }

    #[gpui::test]
    fn public_selection_data_uses_builders_and_readers(cx: &mut TestAppContext) {
        let bounds = Bounds::new(point(px(1.), px(2.)), size(px(30.), px(10.)));
        let hitbox = Hitbox {
            id: HitboxId::placeholder(),
            bounds,
            content_mask: ContentMask { bounds },
            behavior: HitboxBehavior::Normal,
        };
        let scope = TextSelectionScopeId::from_raw(7);
        let endpoint = TextSelectionEndpoint::new(None, bounds.origin)
            .with_content_key(TextSelectionContentKey::new(11));
        let snapshot = TextSelectionSnapshot::new(endpoint, endpoint)
            .with_selecting(true)
            .with_window_points(Some(TextSelectionWindowPoints {
                anchor: bounds.origin,
                cursor: bounds.bottom_right(),
            }))
            .with_coverage(TextSelectionCoverage::Full);
        let registration = TextSelectionRegistration::new(hitbox, bounds)
            .with_scroll_offset(point(px(3.), px(4.)))
            .with_scope(scope)
            .with_document_order(9)
            .with_text_bounds(vec![bounds]);

        assert_eq!(endpoint.entity_id(), None);
        assert_eq!(endpoint.content_point(), bounds.origin);
        assert_eq!(
            endpoint.content_key(),
            Some(TextSelectionContentKey::new(11))
        );
        assert_eq!(snapshot.anchor(), endpoint);
        assert_eq!(snapshot.cursor(), endpoint);
        assert!(snapshot.is_selecting());
        assert_eq!(snapshot.coverage(), TextSelectionCoverage::Full);
        assert_eq!(
            snapshot.window_points(),
            Some(TextSelectionWindowPoints {
                anchor: bounds.origin,
                cursor: bounds.bottom_right(),
            })
        );
        assert_eq!(registration.bounds(), bounds);
        assert_eq!(registration.scroll_offset(), point(px(3.), px(4.)));
        assert_eq!(registration.scope(), scope);
        assert_eq!(registration.document_order(), 9);
        assert_eq!(registration.text_bounds(), &[bounds]);

        let (text, layout) = laid_out_runs(&["aé"], cx).pop().unwrap();
        let text_run = TextSelectionRun::new(text.clone(), layout.clone(), layout.bounds())
            .with_document_order(3);
        assert_eq!(text_run.document_order(), 3);
        assert_eq!(text_run.text(), &text);
        assert_eq!(text_run.layout().len(), layout.len());
        assert_eq!(text_run.bounds(), layout.bounds());

        let projection = TextSelectionProjection {
            ranges: vec![Some(1..3)],
            is_active: true,
        };
        assert_eq!(projection.ranges(), &[Some(1..3)]);
        assert!(projection.is_active());
    }

    #[gpui::test]
    fn selection_handle_is_the_public_adapter_seam(cx: &mut TestAppContext) {
        let selected = Rc::new(Cell::new(false));
        let selected_from_callback = selected.clone();
        cx.update(|cx| {
            let selection = TextSelectionHandle::new("initial", cx);
            let entity_id = selection.entity_id();
            selection.set_fallback_copy_text("updated", cx);
            selection.set_local_selection(true, cx);
            selection
                .subscribe(
                    move |event, _| {
                        if let TextSelectionEvent::SelectionChanged(snapshot) = event {
                            selected_from_callback.set(snapshot.is_some());
                        }
                    },
                    cx,
                )
                .detach();
            selection.focus_with(|_, _| {}, cx);
            selection.copy_with(|_| "copied".to_string(), cx);
            selection.resolve_content_key_with(|_, _| Some(TextSelectionContentKey::new(3)), cx);

            assert_eq!(selection.entity_id(), entity_id);
            assert_eq!(selection.snapshot(cx), None);
            assert_eq!(
                selection.update_runs(&[], cx),
                TextSelectionProjection::default()
            );
        });
        assert!(!selected.get());
    }

    #[gpui::test]
    fn selection_handle_can_subscribe_its_window_to_refresh(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("refresh", cx),
        });
        cx.update(|window, cx| {
            let selection = TextSelectionHandle::new("refresh", cx);
            selection.refresh_window_on_change(window, cx).detach();
        });
    }

    #[gpui::test]
    fn plain_projection_preserves_forward_reversed_and_unicode_ranges(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["aé🙂z"], cx).pop().unwrap();
        let run = text_run(0, text, layout.clone());
        let start = layout.position_for_index(1).unwrap();
        let end = layout.position_for_index(7).unwrap();

        let forward = project_ranges(Some(plain_snapshot(start, end)), std::slice::from_ref(&run));
        let reversed = project_ranges(Some(plain_snapshot(end, start)), &[run]);

        assert_eq!(forward.ranges(), &[Some(1..7)]);
        assert_eq!(reversed.ranges(), &[Some(1..7)]);
        assert!(forward.is_active());
        assert!(reversed.is_active());
    }

    #[gpui::test]
    fn double_click_expands_a_plain_run_to_the_input_word_boundary(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["one café, three"], cx).pop().unwrap();
        let run = text_run(0, text, layout.clone());
        let click = layout.position_for_index(6).unwrap();

        let (anchor, cursor) =
            carets_for_multi_click(std::slice::from_ref(&run), click, 2).unwrap();
        let states = project_ranges(Some(plain_snapshot(anchor.origin, cursor.origin)), &[run]);

        assert_eq!(states.ranges(), &[Some(4..9)]);
    }

    #[gpui::test]
    fn multi_click_uses_text_layout_window_coordinates_at_a_nonzero_origin(
        cx: &mut TestAppContext,
    ) {
        let mut runs = laid_out_runs(&["above", "alpha beta"], cx);
        let (text, layout) = runs.pop().unwrap();
        assert!(layout.bounds().origin.y > px(0.));
        let run = text_run(0, text, layout.clone());
        let click = layout.position_for_index(7).unwrap();

        let (anchor, cursor) =
            carets_for_multi_click(std::slice::from_ref(&run), click, 2).unwrap();
        let projection = project_ranges(Some(plain_snapshot(anchor.origin, cursor.origin)), &[run]);

        assert_eq!(projection.ranges(), &[Some(6..10)]);
    }

    #[gpui::test]
    fn multi_clicks_beside_a_short_line_select_its_last_word_or_the_line(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["a long first line\nend"], cx)
            .pop()
            .unwrap();
        let run = text_run(0, text, layout.clone());
        // Right of "end", inside the run: the first line is wider.
        let beside = layout.position_for_index(21).unwrap() + point(px(20.), px(2.));
        assert!(run.bounds.contains(&beside));
        assert!(layout.index_for_position(beside).is_err());

        let (anchor, cursor) =
            carets_for_multi_click(std::slice::from_ref(&run), beside, 3).unwrap();
        let states = project_ranges(
            Some(plain_snapshot(anchor.origin, cursor.origin)),
            std::slice::from_ref(&run),
        );
        assert_eq!(states.ranges(), &[Some(18..21)]);
        // Two clicks beside the text select the word that ends its line, as
        // in a browser; so do two below the run, beside its last line.
        let below = point(beside.x, run.bounds.bottom() + px(12.));
        for at in [beside, below] {
            let (anchor, cursor) =
                carets_for_multi_click(std::slice::from_ref(&run), at, 2).unwrap();
            let states = project_ranges(
                Some(plain_snapshot(anchor.origin, cursor.origin)),
                std::slice::from_ref(&run),
            );
            assert_eq!(states.ranges(), &[Some(18..21)], "{at:?}");
        }
    }

    #[gpui::test]
    fn triple_click_expands_to_the_input_logical_line_not_the_visual_row(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["second line"], cx).pop().unwrap();
        let run = text_run(0, text, layout.clone());
        let click = layout.position_for_index(4).unwrap();

        let (anchor, cursor) =
            carets_for_multi_click(std::slice::from_ref(&run), click, 4).unwrap();
        let states = project_ranges(Some(plain_snapshot(anchor.origin, cursor.origin)), &[run]);

        assert_eq!(states.ranges(), &[Some(0..11)]);
        assert_eq!(line_range_at("first line\nsecond line\nthird", 15), 11..22);
    }

    #[gpui::test]
    fn plain_projection_spans_multiple_runs_and_leaves_empty_gutters_unselected(
        cx: &mut TestAppContext,
    ) {
        let mut runs = laid_out_runs(&["first", "", "second"], cx);
        let (first_text, first_layout) = runs.remove(0);
        let (gutter_text, gutter_layout) = runs.remove(0);
        let (second_text, second_layout) = runs.remove(0);
        let start = first_layout.position_for_index(2).unwrap();
        let end = second_layout.position_for_index(3).unwrap();
        let states = project_ranges(
            Some(plain_snapshot(start, end)),
            &[
                text_run(2, second_text, second_layout),
                text_run(1, gutter_text, gutter_layout),
                text_run(0, first_text, first_layout),
            ],
        );

        assert_eq!(states.ranges(), &[Some(0..3), None, Some(2..5)]);
        assert!(states.is_active());
    }

    #[gpui::test]
    fn plain_projection_caches_multiple_participant_copies_in_document_order(
        cx: &mut TestAppContext,
    ) {
        let mut runs = laid_out_runs(&["one", "two"], cx);
        let (first_text, first_layout) = runs.remove(0);
        let (second_text, second_layout) = runs.remove(0);
        let snapshot = plain_snapshot(
            first_layout.position_for_index(1).unwrap(),
            second_layout.position_for_index(2).unwrap(),
        );
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let first = FakeParticipant::new("", cx);
            let second = FakeParticipant::new("", cx);
            first.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                1,
                cx,
            );
            second.register(
                &mut selection_state,
                20.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );

            first
                .selection
                .0
                .update(cx, |state, cx| state.set_snapshot(Some(snapshot), cx));
            let projection = first
                .selection
                .update_runs(&[text_run(0, first_text, first_layout)], cx);
            assert_eq!(projection.ranges(), &[Some(1..3)]);
            assert!(projection.is_active());
            second
                .selection
                .0
                .update(cx, |state, cx| state.set_snapshot(Some(snapshot), cx));
            let projection = second
                .selection
                .update_runs(&[text_run(0, second_text, second_layout)], cx);
            assert_eq!(projection.ranges(), &[Some(0..2)]);
            assert!(projection.is_active());

            assert_eq!(selection_state.selected_text(cx), "tw\nne");
        });
    }

    #[gpui::test]
    fn plain_projection_invalidates_cached_copy_when_the_snapshot_changes(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["first"], cx).pop().unwrap();
        let first_snapshot = plain_snapshot(
            layout.position_for_index(1).unwrap(),
            layout.position_for_index(3).unwrap(),
        );
        let changed_snapshot = plain_snapshot(
            layout.position_for_index(3).unwrap(),
            layout.position_for_index(5).unwrap(),
        );
        let run = text_run(0, text, layout);
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let participant = FakeParticipant::new("", cx);
            participant.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            participant.selection.0.update(cx, |state, cx| {
                state.set_snapshot(Some(first_snapshot), cx);
                state.update_runs(std::slice::from_ref(&run));
            });
            assert_eq!(selection_state.selected_text(cx), "ir");

            participant.selection.0.update(cx, |state, cx| {
                state.set_snapshot(Some(changed_snapshot), cx);
            });
            assert_eq!(selection_state.selected_text(cx), "");

            participant.selection.update_runs(&[run], cx);
            assert_eq!(selection_state.selected_text(cx), "st");
            selection_state.clear(cx);
            participant.selection.set_local_selection(true, cx);
            assert_eq!(selection_state.selected_text(cx), "");
        });
    }

    #[gpui::test]
    fn plain_projection_orders_cached_runs_by_frame_order_not_input_order(cx: &mut TestAppContext) {
        let mut runs = laid_out_runs(&["one", "two"], cx);
        let (first_text, first_layout) = runs.remove(0);
        let (second_text, second_layout) = runs.remove(0);
        let snapshot = plain_snapshot(
            first_layout.position_for_index(1).unwrap(),
            second_layout.position_for_index(2).unwrap(),
        );
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let participant = FakeParticipant::new("", cx);
            participant.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            participant.selection.0.update(cx, |state, cx| {
                state.set_snapshot(Some(snapshot), cx);
                state.update_runs(&[
                    text_run(1, first_text, first_layout),
                    text_run(0, second_text, second_layout),
                ]);
            });

            assert_eq!(selection_state.selected_text(cx), "twne");
        });
    }

    #[gpui::test]
    fn plain_projection_safely_rejects_a_text_layout_length_mismatch(cx: &mut TestAppContext) {
        let (_, layout) = laid_out_runs(&["short"], cx).pop().unwrap();
        let start = layout.position_for_index(0).unwrap();
        let end = layout.position_for_index(5).unwrap();
        let states = project_ranges(
            Some(plain_snapshot(start, end)),
            &[text_run(0, SharedString::from("longer"), layout)],
        );

        assert_eq!(states.ranges(), &[None]);
        assert!(states.is_active());
    }

    #[test]
    fn project_selection_lines_handles_non_monotonic_rtl_glyphs() {
        // Visually left-to-right glyphs with descending byte indices, wrapped onto two rows:
        // "א"(0..2) "ב"(2..4) "ג"(4..6) " "(6..7) "ד"(7..9) "ה"(9..11) "ו"(11..13)
        // Row 0: 'ו'(11), 'ה'(9), 'ד'(7), ' '(6)
        // Row 1: 'ג'(4),  'ב'(2), 'א'(0)
        let text = "אבג דהו";
        let glyphs: gpui::ShapedGlyphs = [
            (11usize, 0.0_f32),
            (9, 8.0),
            (7, 16.0),
            (6, 24.0),
            (4, 32.0),
            (2, 40.0),
            (0, 48.0),
        ]
        .into_iter()
        .map(|(index, x)| ShapedGlyph {
            id: gpui::GlyphId(0),
            position: point(px(x), px(0.)),
            index,
            is_emoji: false,
        })
        .collect();
        let wrapped = Arc::new(WrappedLineLayout {
            unwrapped_layout: Arc::new(LineLayout {
                font_size: px(16.),
                width: px(56.),
                ascent: px(12.),
                descent: px(4.),
                runs: vec![ShapedRun {
                    font_id: gpui::FontId(0),
                    glyphs,
                }],
                len: text.len(),
            }),
            wrap_boundaries: smallvec::smallvec![WrapBoundary {
                run_ix: 0,
                glyph_ix: 4,
            }],
            wrap_width: Some(px(32.)),
        });
        let lines = [wrapped];
        let layout = SelectionLayout {
            lines: &lines,
            len: text.len(),
            origin: point(px(10.), px(20.)),
            line_height: px(20.),
            selection_bounds: None,
        };

        // Drag across the first two visual glyphs on row 0 ('ו' at 11..13 and 'ה' at 9..11).
        let row0_partial = project_selection_lines(
            text,
            SelectionLayout {
                lines: layout.lines,
                ..layout
            },
            point(px(10.), px(25.)),
            point(px(26.), px(25.)),
        );
        assert_eq!(row0_partial, Some(9..13));

        // Drag across all of row 1 ('ג' 4..6, 'ב' 2..4, 'א' 0..2).
        let row1_all = project_selection_lines(
            text,
            SelectionLayout {
                lines: layout.lines,
                ..layout
            },
            point(px(8.), px(45.)),
            point(px(50.), px(45.)),
        );
        assert_eq!(row1_all, Some(0..6));

        // Row 0 strictly inside band (RowSelection::All) while row 1 stops before all glyphs.
        let row0_all = project_selection_lines(
            text,
            SelectionLayout {
                lines: layout.lines,
                ..layout
            },
            point(px(10.), px(5.)),
            point(px(8.), px(45.)),
        );
        assert_eq!(row0_all, Some(6..13));
    }

    #[gpui::test]
    fn plain_projection_selects_wrapped_row_boundaries_accurately(cx: &mut TestAppContext) {
        struct NarrowWrappedView {
            text: SharedString,
            layout: Option<TextLayout>,
        }

        impl Render for NarrowWrappedView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let styled = StyledText::new(self.text.clone());
                self.layout = Some(styled.layout().clone());
                div().w(px(110.)).child(styled)
            }
        }

        let text = SharedString::from("Approve the draft first. Sending still requires approval.");
        let view = cx.add_window({
            let text = text.clone();
            move |_, _| NarrowWrappedView { text, layout: None }
        });
        cx.update_window(*view, |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
        let layout = cx.update(|cx| view.read(cx).unwrap().layout.clone().unwrap());
        let lines = layout.line_layouts();
        assert!(
            !lines[0].wrap_boundaries.is_empty(),
            "text must wrap onto multiple visual rows"
        );

        let run = text_run(0, text, layout.clone());
        let origin = layout.bounds().origin;
        let line_height = layout.line_height();
        let shaped = &lines[0].unwrapped_layout;
        let mut row_start = 0;
        let mut row_ranges = Vec::new();
        for boundary in &lines[0].wrap_boundaries {
            let row_end = shaped.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index;
            row_ranges.push(row_start..row_end);
            row_start = row_end;
        }
        row_ranges.push(row_start..lines[0].len());

        for (row_ix, expected) in row_ranges.into_iter().enumerate() {
            let y = origin.y + line_height * (row_ix as f32 + 0.5);
            let before = point(origin.x - px(4.), y);
            let after = point(origin.x + px(400.), y);
            for (start, end) in [(before, after), (after, before)] {
                let states =
                    project_ranges(Some(plain_snapshot(start, end)), std::slice::from_ref(&run));
                assert_eq!(
                    states.ranges(),
                    &[Some(expected.clone())],
                    "row {row_ix} mismatch for {start:?}..{end:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn begin_update_and_end_publish_a_cross_participant_selection(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let first = FakeParticipant::new("first", cx);
            let second = FakeParticipant::new("second", cx);
            first.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            second.register(
                &mut selection_state,
                20.,
                TextSelectionScopeId::default(),
                1,
                cx,
            );

            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(1.), px(25.)), cx);
            assert!(selection_state.has_selection(cx));
            assert_eq!(selection_state.selected_text(cx), "first\nsecond");

            selection_state.end(cx);
            assert!(!selection_state.is_selecting());
        });
    }

    #[gpui::test]
    fn shift_extension_keeps_its_original_anchor_when_reversed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let participant = FakeParticipant::new("participant", cx);
            participant.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );

            selection_state.begin(point(px(2.), px(2.)), false, cx);
            selection_state.end(cx);
            selection_state.begin(point(px(8.), px(2.)), true, cx);
            selection_state.end(cx);
            let first_anchor = selection_state.snapshot().unwrap().anchor();

            selection_state.begin(point(px(0.), px(2.)), true, cx);
            selection_state.end(cx);
            let reversed = selection_state.snapshot().unwrap();
            assert_eq!(reversed.anchor(), first_anchor);
            assert!(reversed.cursor().content_point().x < reversed.anchor().content_point().x);
        });
    }

    #[gpui::test]
    fn content_key_resolver_runs_outside_the_window_state_lease(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let state = cx.new(|_| WindowSelectionState::default());
            let participant = FakeParticipant::new("virtual", cx);
            let state_for_callback = state.clone();
            participant.selection.resolve_content_key_with(
                move |_, cx| {
                    let _ = state_for_callback.read(cx).snapshot();
                    Some(TextSelectionContentKey::new(7))
                },
                cx,
            );
            state.update(cx, |state, cx| {
                participant.register(state, 0., TextSelectionScopeId::default(), 0, cx);
                state.begin(point(px(1.), px(1.)), false, cx);
                state.update(point(px(8.), px(1.)), cx);
            });

            WindowSelectionState::resolve_content_keys(&state, cx);

            assert_eq!(
                state.read(cx).snapshot().unwrap().cursor().content_key(),
                Some(TextSelectionContentKey::new(7))
            );
        });
    }

    #[gpui::test]
    fn active_dnd_does_not_move_a_text_selection_cursor(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("unused", cx),
        });
        window
            .update(cx, |_, window, cx| {
                let mut state = WindowSelectionState::default();
                let participant = FakeParticipant::new("participant", cx);
                participant.register(&mut state, 0., TextSelectionScopeId::default(), 0, cx);
                state.begin(point(px(1.), px(1.)), false, cx);
                let before = state.cursor.as_ref().unwrap().point;
                state.update_in_window_with_active_drag(point(px(80.), px(1.)), true, window, cx);
                assert_eq!(state.cursor.as_ref().unwrap().point, before);
            })
            .unwrap();
    }

    #[gpui::test]
    fn shift_extension_falls_back_when_the_anchor_participant_was_swept(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let first = FakeParticipant::new("first", cx);
            let second = FakeParticipant::new("second", cx);
            first.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(8.), px(1.)), cx);
            selection_state.end(cx);

            selection_state.finish_frame(cx);
            selection_state.finish_frame(cx);
            second.register(
                &mut selection_state,
                20.,
                TextSelectionScopeId::default(),
                1,
                cx,
            );
            selection_state.begin(point(px(1.), px(21.)), true, cx);
            selection_state.update(point(px(8.), px(21.)), cx);
            selection_state.end(cx);

            assert_eq!(selection_state.selected_text(cx), "second");
        });
    }

    #[gpui::test]
    fn scope_and_suppression_prevent_unrelated_participants_from_participating(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let base = FakeParticipant::new("base", cx);
            let modal = FakeParticipant::new("modal", cx);
            base.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            modal.register(&mut selection_state, 20., TextSelectionScopeId(1), 1, cx);

            selection_state.set_active_scope(TextSelectionScopeId(1), cx);
            selection_state.begin(point(px(1.), px(21.)), false, cx);
            selection_state.update(point(px(8.), px(21.)), cx);
            selection_state.end(cx);
            assert_eq!(selection_state.selected_text(cx), "modal");

            selection_state.clear(cx);
            GlobalState::init(cx);
            GlobalState::suppress_text_selection(cx);
            selection_state.begin(point(px(1.), px(21.)), false, cx);
            selection_state.update(point(px(8.), px(21.)), cx);
            assert!(!selection_state.has_selection(cx));
        });
    }

    #[gpui::test]
    fn dead_participants_are_pruned_and_empty_selection_falls_back_safely(cx: &mut TestAppContext) {
        let selection_state = cx.update(|cx| {
            let selection_state = cx.new(|_| WindowSelectionState::default());
            let participant = FakeParticipant::new("gone", cx);
            selection_state.update(cx, |selection_state, cx| {
                participant.register(selection_state, 0., TextSelectionScopeId::default(), 0, cx)
            });
            selection_state
        });
        cx.update(|cx| {
            selection_state.update(cx, |selection_state, cx| {
                selection_state.begin(point(px(1.), px(1.)), false, cx);
                selection_state.update(point(px(8.), px(1.)), cx);
                selection_state.end(cx);

                assert_eq!(selection_state.selected_text(cx), "");
                assert!(!selection_state.has_selection(cx));
            });
        });
    }

    #[gpui::test]
    fn text_selection_namespace_reports_copies_ends_and_clears_selection(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("copied", cx),
        });
        cx.update(|window, cx| {
            let selection = view.read(cx).selection.clone();
            let selection_state = WindowSelectionState::ensure(window, cx);
            selection_state.update(cx, |selection_state, cx| {
                FakeParticipant { selection }.register(
                    selection_state,
                    0.,
                    TextSelectionScopeId::default(),
                    0,
                    cx,
                );
                selection_state.begin(point(px(1.), px(1.)), false, cx);
                selection_state.update(point(px(8.), px(1.)), cx);
            });

            assert!(TextSelection::has_selection(window, cx));
            assert_eq!(TextSelection::selected_text(window, cx), "copied");
            TextSelection::end(window, cx);
            assert!(TextSelection::has_selection(window, cx));
            TextSelection::clear(window, cx);
            assert!(!TextSelection::has_selection(window, cx));
            assert_eq!(TextSelection::selected_text(window, cx), "");
        });
    }

    #[gpui::test]
    fn two_windows_isolate_selection_copy_clear_and_release_ownership(cx: &mut TestAppContext) {
        let first = cx.add_window(|_, cx| WindowOwnedSelectionView {
            selection: TextSelectionHandle::new("first", cx),
        });
        let second = cx.add_window(|_, cx| WindowOwnedSelectionView {
            selection: TextSelectionHandle::new("second", cx),
        });
        let first_selection = cx.update(|cx| first.read(cx).unwrap().selection.clone());
        let second_selection = cx.update(|cx| second.read(cx).unwrap().selection.clone());

        let first_state = cx
            .update_window(*first, |_, window, cx| {
                let _ = window.draw(cx);
                first_selection.set_local_selection(true, cx);
                assert_eq!(TextSelection::selected_text(window, cx), "first");
                WindowSelectionState::existing(window, cx)
                    .unwrap()
                    .downgrade()
            })
            .unwrap();
        cx.update_window(*second, |_, window, cx| {
            let _ = window.draw(cx);
            second_selection.set_local_selection(true, cx);
            assert_eq!(TextSelection::selected_text(window, cx), "second");
        })
        .unwrap();

        cx.update_window(*first, |_, window, cx| {
            TextSelection::clear(window, cx);
            assert_eq!(TextSelection::selected_text(window, cx), "");
        })
        .unwrap();
        cx.update_window(*second, |_, window, cx| {
            assert_eq!(TextSelection::selected_text(window, cx), "second");
        })
        .unwrap();

        cx.update_window(*first, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();

        assert!(first_state.upgrade().is_none());
        cx.update_window(*second, |_, window, cx| {
            assert_eq!(TextSelection::selected_text(window, cx), "second");
        })
        .unwrap();
        cx.update(|cx| {
            assert_eq!(cx.global::<SelectionStateRegistry>().0.len(), 1);
        });
    }

    #[gpui::test]
    fn copy_callback_can_reenter_window_and_handle_selection(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SelectionElementOnlyView);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let state = WindowSelectionState::existing(window, cx).unwrap();
            let selection = TextSelectionHandle::new("fallback", cx);
            let state_for_copy = state.clone();
            let selection_for_copy = selection.clone();
            selection.copy_with(
                move |cx: &mut App| {
                    state_for_copy.update(cx, |state, _| {
                        assert!(state.snapshot().is_some());
                    });
                    assert!(selection_for_copy.snapshot(cx).is_some());
                    selection_for_copy.set_fallback_copy_text("reentered", cx);
                    "reentrant copy".to_string()
                },
                cx,
            );
            state.update(cx, |state, cx| {
                FakeParticipant {
                    selection: selection.clone(),
                }
                .register(state, 0., TextSelectionScopeId::default(), 0, cx);
                state.begin(point(px(1.), px(1.)), false, cx);
                state.update(point(px(8.), px(1.)), cx);
                state.end(cx);
            });

            assert_eq!(TextSelection::selected_text(window, cx), "reentrant copy");
        });
    }

    #[gpui::test]
    fn cross_participant_selection_excludes_participants_outside_its_document_interval(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let first = FakeParticipant::new("first", cx);
            let second = FakeParticipant::new("second", cx);
            let third = FakeParticipant::new("third", cx);
            first.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            second.register(
                &mut selection_state,
                20.,
                TextSelectionScopeId::default(),
                1,
                cx,
            );
            third.register(
                &mut selection_state,
                40.,
                TextSelectionScopeId::default(),
                2,
                cx,
            );

            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(1.), px(25.)), cx);
            selection_state.end(cx);

            assert_eq!(selection_state.selected_text(cx), "first\nsecond");
            assert!(third.selection.snapshot(cx).is_none());
        });
    }

    #[gpui::test]
    fn changing_scope_clears_the_previous_scope_selection(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let base = FakeParticipant::new("base", cx);
            let modal = FakeParticipant::new("modal", cx);
            base.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            modal.register(
                &mut selection_state,
                20.,
                TextSelectionScopeId::from_raw(1),
                1,
                cx,
            );

            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(8.), px(1.)), cx);
            selection_state.end(cx);
            selection_state.set_active_scope(TextSelectionScopeId::from_raw(1), cx);

            assert!(!selection_state.has_selection(cx));
            assert!(base.selection.snapshot(cx).is_none());
        });
    }

    #[gpui::test]
    fn blank_only_drag_never_publishes_or_copies_selection(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let participant = FakeParticipant::new("participant", cx);
            participant.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );

            selection_state.begin(point(px(200.), px(1.)), false, cx);
            selection_state.update(point(px(200.), px(8.)), cx);
            selection_state.end(cx);

            assert!(!selection_state.has_selection(cx));
            assert_eq!(selection_state.selected_text(cx), "");
            assert!(participant.selection.snapshot(cx).is_none());
        });
    }

    #[gpui::test]
    fn unmounted_selection_does_not_revive_when_the_participant_returns(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let participant = FakeParticipant::new("stale", cx);
            participant.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(8.), px(1.)), cx);
            selection_state.end(cx);
            assert_eq!(selection_state.selected_text(cx), "stale");

            selection_state.finish_frame(cx);
            selection_state.finish_frame(cx);
            assert_eq!(selection_state.selected_text(cx), "");
            assert!(participant.selection.snapshot(cx).is_none());
            participant.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            assert_eq!(selection_state.selected_text(cx), "");
            assert!(participant.selection.snapshot(cx).is_none());

            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(8.), px(1.)), cx);
            selection_state.end(cx);
            assert_eq!(selection_state.selected_text(cx), "stale");
        });
    }

    #[gpui::test]
    fn removing_an_unselected_participant_preserves_the_current_selection(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let selected = FakeParticipant::new("selected", cx);
            let unrelated = FakeParticipant::new("unrelated", cx);
            let scope = TextSelectionScopeId::default();
            selected.register(&mut selection_state, 0., scope, 0, cx);
            unrelated.register(&mut selection_state, 20., scope, 1, cx);
            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(8.), px(1.)), cx);
            selection_state.end(cx);
            assert_eq!(selection_state.selected_text(cx), "selected");

            selection_state.finish_frame(cx);
            selected.register(&mut selection_state, 0., scope, 0, cx);
            selection_state.finish_frame(cx);
            assert_eq!(selection_state.selected_text(cx), "selected");
            unrelated.register(&mut selection_state, 20., scope, 1, cx);
            assert_eq!(selection_state.selected_text(cx), "selected");
        });
    }

    #[gpui::test]
    fn removing_either_range_endpoint_discards_the_shared_selection(cx: &mut TestAppContext) {
        for remove_anchor in [true, false] {
            cx.update(|cx| {
                let mut selection_state = WindowSelectionState::default();
                let anchor = FakeParticipant::new("anchor", cx);
                let cursor = FakeParticipant::new("cursor", cx);
                let scope = TextSelectionScopeId::default();
                anchor.register(&mut selection_state, 0., scope, 0, cx);
                cursor.register(&mut selection_state, 20., scope, 1, cx);
                selection_state.begin(point(px(1.), px(1.)), false, cx);
                selection_state.update(point(px(8.), px(21.)), cx);
                selection_state.end(cx);
                assert_eq!(selection_state.selected_text(cx), "anchor\ncursor");
                selection_state.finish_frame(cx);

                if remove_anchor {
                    cursor.register(&mut selection_state, 20., scope, 1, cx);
                } else {
                    anchor.register(&mut selection_state, 0., scope, 0, cx);
                }
                selection_state.finish_frame(cx);
                assert_eq!(selection_state.selected_text(cx), "");
                anchor.register(&mut selection_state, 0., scope, 0, cx);
                cursor.register(&mut selection_state, 20., scope, 1, cx);
                assert_eq!(selection_state.selected_text(cx), "");
            });
        }
    }

    #[gpui::test]
    fn clear_or_unmount_stops_auto_scroll_before_discarding_the_anchor(cx: &mut TestAppContext) {
        for unmount in [false, true] {
            let commands = Rc::new(RefCell::new(Vec::new()));
            let observed = commands.clone();
            let (mut selection_state, participant) = cx.update(|cx| {
                let selection_state = WindowSelectionState::default();
                let participant = FakeParticipant::new("scroll", cx);
                participant
                    .selection
                    .subscribe(
                        move |event, _| {
                            if let TextSelectionEvent::AutoScroll(delta) = event {
                                observed.borrow_mut().push(*delta);
                            }
                        },
                        cx,
                    )
                    .detach();
                (selection_state, participant)
            });
            cx.run_until_parked();
            cx.update(|cx| {
                participant.register(
                    &mut selection_state,
                    0.,
                    TextSelectionScopeId::default(),
                    0,
                    cx,
                );

                selection_state.begin(point(px(1.), px(1.)), false, cx);
                selection_state.update(point(px(1.), px(25.)), cx);
                if unmount {
                    selection_state.finish_frame(cx);
                    selection_state.finish_frame(cx);
                } else {
                    selection_state.clear(cx);
                }
            });
            cx.run_until_parked();
            assert!(commands.borrow().iter().any(Option::is_some));
            assert_eq!(commands.borrow().last(), Some(&None));
        }
    }

    #[gpui::test]
    fn drag_auto_scroll_stops_when_the_content_mask_collapses(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("unused", cx),
        });
        window
            .update(cx, |_, window, cx| {
                let state = cx.new(|_| WindowSelectionState::default());
                let participant = FakeParticipant::new("participant", cx);
                state.update(cx, |state, cx| {
                    participant.register(state, 0., TextSelectionScopeId::default(), 0, cx);
                    state.begin(point(px(1.), px(1.)), false, cx);
                });
                // The scrollable ancestor got clipped away mid-drag, so the
                // refreshed registration carries a collapsed content mask.
                let collapsed = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(0.)));
                state.update(cx, |state, cx| {
                    state.register_participant(
                        participant.selection.clone(),
                        TextSelectionRegistration::new(
                            Hitbox {
                                id: HitboxId::placeholder(),
                                bounds: collapsed,
                                content_mask: ContentMask { bounds: collapsed },
                                behavior: HitboxBehavior::Normal,
                            },
                            collapsed,
                        )
                        .with_text_bounds(vec![collapsed]),
                        cx,
                    );
                    state.update_in_window(point(px(1.), px(50.)), window, cx);
                    assert!(!state.auto_scroll.is_active());
                    assert!(state.auto_scroll.last_drag_position.is_none());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn drag_auto_scroll_starts_at_the_edge_that_hides_text(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("unused", cx),
        });
        let registration = |bounds: Bounds<Pixels>, mask: Bounds<Pixels>| {
            TextSelectionRegistration::new(
                Hitbox {
                    id: HitboxId::placeholder(),
                    bounds,
                    content_mask: ContentMask { bounds: mask },
                    behavior: HitboxBehavior::Normal,
                },
                bounds,
            )
            .with_text_bounds(vec![bounds])
        };
        window
            .update(cx, |_, window, cx| {
                let state = cx.new(|_| WindowSelectionState::default());
                let card = FakeParticipant::new("card", cx);
                let below = FakeParticipant::new("below", cx);
                // A card clips its own text and hides none of it.
                let card_bounds = Bounds::new(point(px(0.), px(40.)), size(px(100.), px(20.)));
                state.update(cx, |state, cx| {
                    state.register_participant(
                        card.selection.clone(),
                        registration(card_bounds, card_bounds),
                        cx,
                    );
                    state.begin(point(px(1.), px(45.)), false, cx);

                    // Nothing is hidden: leaving the card scrolls nothing.
                    state.update_in_window(point(px(1.), px(70.)), window, cx);
                    assert!(!state.auto_scroll.is_active());

                    // The viewport ends at 200 and cuts the text below the card.
                    let cut = Bounds::new(point(px(0.), px(190.)), size(px(100.), px(20.)));
                    let seen = Bounds::new(point(px(0.), px(190.)), size(px(100.), px(10.)));
                    state.register_participant(
                        below.selection.clone(),
                        registration(cut, seen),
                        cx,
                    );
                    state.update_in_window(point(px(1.), px(70.)), window, cx);
                    assert!(!state.auto_scroll.is_active());
                    state.update_in_window(point(px(1.), px(195.)), window, cx);
                    assert!(state.auto_scroll.is_active());
                    assert_eq!(
                        state.auto_scroll.last_drag_position,
                        Some(point(px(1.), px(195.)))
                    );
                    // Back inside the viewport, the scroll stops.
                    state.update_in_window(point(px(1.), px(70.)), window, cx);
                    assert!(!state.auto_scroll.is_active());
                    state.clear(cx);
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn pointer_moves_after_a_click_do_not_auto_scroll(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("unused", cx),
        });
        window
            .update(cx, |_, window, cx| {
                let state = cx.new(|_| WindowSelectionState::default());
                let participant = FakeParticipant::new("participant", cx);
                state.update(cx, |state, cx| {
                    participant.register(state, 0., TextSelectionScopeId::default(), 0, cx);
                    // A click on text keeps its anchor so shift-click can extend it.
                    state.begin(point(px(1.), px(1.)), false, cx);
                    state.end(cx);
                    assert!(state.anchor.is_some());

                    state.update_in_window(point(px(1.), px(50.)), window, cx);
                    assert!(!state.auto_scroll.is_active());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn proxy_endpoints_break_equal_position_ties_by_document_order(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let later = FakeParticipant::new("later", cx);
            let earlier = FakeParticipant::new("earlier", cx);
            later.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                2,
                cx,
            );
            earlier.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                1,
                cx,
            );

            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(200.), px(25.)), cx);
            let endpoint = selection_state.snapshot().unwrap().cursor();

            assert_eq!(endpoint.entity_id(), Some(earlier.selection.entity_id()));
        });
    }

    #[gpui::test]
    fn equal_area_hovered_participants_break_ties_by_document_order(cx: &mut TestAppContext) {
        cx.update(|cx| {
            for _ in 0..64 {
                let mut selection_state = WindowSelectionState::default();
                let later = FakeParticipant::new("later", cx);
                let earliest = FakeParticipant::new("earliest", cx);
                let middle = FakeParticipant::new("middle", cx);
                later.register(
                    &mut selection_state,
                    0.,
                    TextSelectionScopeId::default(),
                    30,
                    cx,
                );
                earliest.register(
                    &mut selection_state,
                    0.,
                    TextSelectionScopeId::default(),
                    10,
                    cx,
                );
                middle.register(
                    &mut selection_state,
                    0.,
                    TextSelectionScopeId::default(),
                    20,
                    cx,
                );

                selection_state.begin(point(px(1.), px(1.)), false, cx);
                selection_state.update(point(px(8.), px(1.)), cx);

                assert_eq!(
                    selection_state.snapshot().unwrap().anchor().entity_id(),
                    Some(earliest.selection.entity_id())
                );
            }
        });
    }

    #[gpui::test]
    fn text_selection_namespace_is_a_safe_no_op_until_the_element_is_rendered(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("not enabled", cx),
        });
        cx.update(|window, cx| {
            assert!(!TextSelection::has_selection(window, cx));
            assert_eq!(TextSelection::selected_text(window, cx), "");
            TextSelection::clear(window, cx);
            TextSelection::end(window, cx);
            assert!(!TextSelection::has_selection(window, cx));
        });
    }

    #[gpui::test]
    fn unit_selection_element_supports_scope_and_registration_on_the_first_frame(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| FirstFrameScopedSelectionView {
            selection: TextSelectionHandle::new("first frame", cx),
        });
        let selection = cx.update(|_, cx| view.read(cx).selection.clone());

        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let state = WindowSelectionState::existing(window, cx).unwrap();
            assert_eq!(
                state.read(cx).active_scope,
                TextSelectionScopeId::from_raw(23)
            );
            assert!(
                state
                    .read(cx)
                    .participants
                    .borrow()
                    .contains_key(&selection.entity_id())
            );
        });
    }

    #[gpui::test]
    fn lazy_registration_does_not_enable_queries_without_the_element(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| WindowSelectionView {
            selection: TextSelectionHandle::new("registered", cx),
        });
        cx.update(|window, cx| {
            let selection = TextSelectionHandle::new("registered", cx);
            selection.set_local_selection(true, cx);
            let bounds = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(20.)));
            let hitbox = Hitbox {
                id: HitboxId::placeholder(),
                bounds,
                content_mask: ContentMask { bounds },
                behavior: HitboxBehavior::Normal,
            };
            selection.register(
                TextSelectionRegistration::new(hitbox, bounds).with_text_bounds(vec![bounds]),
                window,
                cx,
            );
            assert_eq!(TextSelection::selected_text(window, cx), "");
            assert!(!TextSelection::has_selection(window, cx));
            TextSelection::clear(window, cx);
            assert_eq!(TextSelection::selected_text(window, cx), "");
        });
    }

    struct RetainedSelectionText {
        text: Entity<crate::text::TextViewState>,
        renders: Rc<Cell<usize>>,
        scrollable: bool,
    }

    impl RetainedSelectionText {
        fn new(text: &str, cx: &mut App) -> Entity<Self> {
            let text = cx.new(|cx| crate::text::TextViewState::markdown(text, cx));
            cx.new(|_| Self {
                text,
                renders: Rc::new(Cell::new(0)),
                scrollable: false,
            })
        }
    }

    impl Render for RetainedSelectionText {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div()
                .w(px(240.))
                .h(px(32.))
                .child(crate::text::TextView::new(&self.text).scrollable(self.scrollable))
        }
    }

    struct RetainedSelectionRoot {
        texts: Vec<Entity<RetainedSelectionText>>,
    }

    impl Render for RetainedSelectionRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(TextSelectionLayer)
                .children(self.texts.iter().cloned())
        }
    }

    #[cfg(feature = "gpui-fast")]
    struct RetainedScrollingSelectionRoot {
        text: Entity<RetainedSelectionText>,
        unrelated: Entity<RetainedSelectionText>,
        scroll: gpui::ScrollHandle,
    }

    #[cfg(feature = "gpui-fast")]
    impl Render for RetainedScrollingSelectionRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(TextSelectionLayer)
                .child(
                    div()
                        .id("scrolling-texts")
                        .w(px(240.))
                        .h(px(64.))
                        .flex_none()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .child(div().h(px(352.)).child(self.text.clone())),
                )
                .child(self.unrelated.clone())
        }
    }

    fn draw_selection_frame(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    /// Dispatch the gesture and copy in the same update, before either paint
    /// or the TextView's selection subscription can repair its copy cache.
    fn select_retained_texts(
        last: usize,
        release: bool,
        cx: &mut gpui::VisualTestContext,
    ) -> String {
        cx.update(|window, cx| {
            let state = WindowSelectionState::existing(window, cx).unwrap();
            let mut bounds = state
                .read(cx)
                .participants
                .borrow()
                .values()
                .map(|participant| participant.registration.text_bounds[0])
                .collect::<Vec<_>>();
            bounds.sort_by(|a, b| a.top().partial_cmp(&b.top()).unwrap());
            let start = point(bounds[0].left() + px(0.1), bounds[0].center().y);
            let end = point(bounds[last].right() - px(0.1), bounds[last].center().y);
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    position: start,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: end,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            if release {
                window.dispatch_event(
                    gpui::PlatformInput::MouseUp(MouseUpEvent {
                        position: end,
                        button: MouseButton::Left,
                        modifiers: gpui::Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
            }
            assert!(TextSelection::has_selection(window, cx));
            TextSelection::selected_text(window, cx)
        })
    }

    /// Uses only the original public TextView/selection APIs and real retained
    /// views, so this also runs against the implementation before this fix.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn active_selection_keeps_unrelated_text_views_retained(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (root, cx) = cx.add_window_view(|_, cx| RetainedSelectionRoot {
            texts: ["alpha", "bravo", "charlie"]
                .into_iter()
                .map(|text| RetainedSelectionText::new(text, cx))
                .collect(),
        });
        draw_selection_frame(cx);
        draw_selection_frame(cx);
        assert_eq!(select_retained_texts(0, false, cx).trim(), "alpha");
        draw_selection_frame(cx);
        draw_selection_frame(cx);
        let texts = root.read_with(cx, |root, _| root.texts.clone());
        let unrelated = texts[1].read_with(cx, |text, _| text.renders.clone());
        let before = unrelated.get();
        let first_line = cx.update(|window, cx| {
            let state = WindowSelectionState::existing(window, cx).unwrap();
            state
                .read(cx)
                .participants
                .borrow()
                .values()
                .map(|participant| participant.registration.text_bounds[0])
                .min_by(|a, b| a.top().partial_cmp(&b.top()).unwrap())
                .unwrap()
        });
        for fraction in [0.2, 0.4, 0.6, 0.8] {
            cx.update(|window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(
                            first_line.left() + first_line.size.width * fraction,
                            first_line.center().y,
                        ),
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
            });
            draw_selection_frame(cx);
        }
        assert_ne!(
            cx.update(|window, cx| TextSelection::selected_text(window, cx))
                .trim(),
            "alpha"
        );
        assert_eq!(
            unrelated.get(),
            before,
            "active registration redrew an unrelated view"
        );
    }

    #[gpui::test]
    fn active_selection_frame_publication_visits_participants_linearly(cx: &mut TestAppContext) {
        for count in [4, 16] {
            cx.update(crate::init);
            let (_, cx) = cx.add_window_view(|_, cx| RetainedSelectionRoot {
                texts: (0..count)
                    .map(|_| RetainedSelectionText::new("text", cx))
                    .collect(),
            });
            draw_selection_frame(cx);
            draw_selection_frame(cx);
            assert_eq!(select_retained_texts(0, false, cx).trim(), "text");
            draw_selection_frame(cx);
            draw_selection_frame(cx);
            cx.update(|window, cx| {
                let state = WindowSelectionState::existing(window, cx).unwrap();
                state.read(cx).snapshot_visits.set(0);
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let state = WindowSelectionState::existing(window, cx).unwrap();
                let visits = state.read(cx).snapshot_visits.get();
                assert!(
                    visits >= count,
                    "the frame must actually visit the participants"
                );
                assert!(
                    visits <= 3 * count,
                    "{count} participants required {visits} snapshot visits"
                );
            });
        }
    }

    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn scrolling_selected_text_does_not_rebuild_unrelated_document_order(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let scrolling = RetainedSelectionText::new("alpha\n\nbravo\n\ncharlie\n\ndelta", cx);
            scrolling.update(cx, |text, _| text.scrollable = true);
            RetainedSelectionRoot {
                texts: vec![scrolling, RetainedSelectionText::new("unrelated", cx)],
            }
        });
        draw_selection_frame(cx);
        draw_selection_frame(cx);
        assert_eq!(select_retained_texts(0, false, cx).trim(), "alpha");
        draw_selection_frame(cx);
        draw_selection_frame(cx);
        let unrelated = root.read_with(cx, |root, cx| root.texts[1].read(cx).renders.clone());
        let before = unrelated.get();
        let previous_offset = cx.update(|window, cx| {
            let state = WindowSelectionState::existing(window, cx).unwrap();
            let registration = state
                .read(cx)
                .participants
                .borrow()
                .values()
                .find(|participant| participant.registration.self_scroll)
                .unwrap()
                .registration
                .clone();
            let offset = registration.scroll_offset;
            window.dispatch_event(
                gpui::PlatformInput::Scroll(ScrollEvent {
                    position: registration.bounds.center(),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }),
                cx,
            );
            offset
        });
        for _ in 0..3 {
            draw_selection_frame(cx);
        }
        cx.update(|window, cx| {
            let state = WindowSelectionState::existing(window, cx).unwrap();
            let participants = state.read(cx).participants.borrow();
            let scrolling = participants
                .values()
                .find(|participant| participant.registration.self_scroll)
                .unwrap();
            assert_ne!(
                scrolling.registration.scroll_offset, previous_offset,
                "the content must actually scroll"
            );
            assert!(!state.read(cx).refresh_held_cursor.get());
        });
        assert_eq!(
            unrelated.get(),
            before,
            "a content scroll must not request a full order rebuild"
        );
    }

    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn ancestor_scrolling_keeps_unrelated_text_views_retained(cx: &mut TestAppContext) {
        for selected in [false, true] {
            cx.update(crate::init);
            let (root, cx) = cx.add_window_view(|_, cx| RetainedScrollingSelectionRoot {
                text: RetainedSelectionText::new("alpha", cx),
                unrelated: RetainedSelectionText::new("unrelated", cx),
                scroll: gpui::ScrollHandle::new(),
            });
            draw_selection_frame(cx);
            draw_selection_frame(cx);
            if selected {
                assert_eq!(select_retained_texts(0, true, cx).trim(), "alpha");
                draw_selection_frame(cx);
                draw_selection_frame(cx);
            }
            let (scroll, renders, text) = root.read_with(cx, |root, cx| {
                (
                    root.scroll.clone(),
                    root.unrelated.read(cx).renders.clone(),
                    root.text.read(cx).text.clone(),
                )
            });
            let before = renders.get();
            let bounds_before = text.read_with(cx, |text, _| text.bounds());
            for _ in 0..4 {
                let previous_offset = scroll.offset();
                cx.update(|window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::Scroll(ScrollEvent {
                            position: point(px(20.), px(20.)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(-4.))),
                            touch_phase: TouchPhase::Moved,
                            ..Default::default()
                        }),
                        cx,
                    );
                });
                for _ in 0..3 {
                    draw_selection_frame(cx);
                }
                assert_ne!(scroll.offset(), previous_offset, "the ancestor must scroll");
                assert_eq!(
                    renders.get(),
                    before,
                    "ancestor scrolling rebuilt an unrelated text view (selected: {selected})"
                );
                let copied = cx.update(|window, cx| TextSelection::selected_text(window, cx));
                assert_eq!(copied.trim(), if selected { "alpha" } else { "" });
            }
            assert_ne!(text.read_with(cx, |text, _| text.bounds()), bounds_before);
        }
    }

    #[gpui::test]
    fn retained_text_order_survives_partial_frames_insertion_and_reordering(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let (root, cx) = cx.add_window_view(|_, cx| RetainedSelectionRoot {
            texts: ["alpha", "bravo", "charlie"]
                .into_iter()
                .map(|text| RetainedSelectionText::new(text, cx))
                .collect(),
        });
        draw_selection_frame(cx);
        draw_selection_frame(cx);
        let words = |text: String| {
            text.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            words(select_retained_texts(2, true, cx)),
            ["alpha", "bravo", "charlie"]
        );
        let texts = root.read_with(cx, |root, _| root.texts.clone());
        for _ in 0..3 {
            texts[1].update(cx, |_, cx| cx.notify());
            draw_selection_frame(cx);
            assert_eq!(
                words(cx.update(|window, cx| TextSelection::selected_text(window, cx))),
                ["alpha", "bravo", "charlie"]
            );
        }
        root.update(cx, |root, cx| {
            root.texts
                .insert(1, RetainedSelectionText::new("delta", cx));
            cx.notify();
        });
        for _ in 0..3 {
            draw_selection_frame(cx);
        }
        assert_eq!(
            words(cx.update(|window, cx| TextSelection::selected_text(window, cx))),
            ["alpha", "delta", "bravo", "charlie"]
        );
        root.update(cx, |root, cx| {
            root.texts.swap(1, 2);
            cx.notify();
        });
        for _ in 0..3 {
            draw_selection_frame(cx);
        }
        assert_eq!(
            words(cx.update(|window, cx| TextSelection::selected_text(window, cx))),
            ["alpha", "bravo", "delta", "charlie"]
        );
        #[cfg(feature = "gpui-fast")]
        {
            let renders = texts[0].read_with(cx, |text, _| text.renders.clone());
            let before = renders.get();
            for _ in 0..3 {
                draw_selection_frame(cx);
            }
            assert_eq!(renders.get(), before, "order recovery must settle");
        }
        // Keep the endpoint's entity alive after removing its element. A
        // later remount must not resurrect the retired window gesture.
        root.update(cx, |root, cx| {
            root.texts.pop();
            cx.notify();
        });
        draw_selection_frame(cx);
        draw_selection_frame(cx);
        assert!(
            cx.update(|window, cx| TextSelection::selected_text(window, cx))
                .is_empty()
        );
        root.update(cx, |root, cx| {
            root.texts.push(texts[2].clone());
            cx.notify();
        });
        draw_selection_frame(cx);
        assert!(
            cx.update(|window, cx| TextSelection::selected_text(window, cx))
                .is_empty()
        );
    }

    /// A view reading the window's selection state, beside selectable text,
    /// counting its renders.
    #[cfg(feature = "gpui-fast")]
    struct SelectionStateReader {
        renders: Rc<Cell<usize>>,
    }

    #[cfg(feature = "gpui-fast")]
    impl Render for SelectionStateReader {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            if let Some(state) = WindowSelectionState::existing(window, cx) {
                let _ = state.read(cx).participants.borrow().len();
            }
            div().size_full()
        }
    }

    /// The selectable text of a [`ToggleSelectionElementView`] beside a
    /// [`SelectionStateReader`].
    #[cfg(feature = "gpui-fast")]
    struct ReaderBesideSelectionView {
        text: gpui::Entity<ToggleSelectionElementView>,
        reader: gpui::Entity<SelectionStateReader>,
    }

    #[cfg(feature = "gpui-fast")]
    impl Render for ReaderBesideSelectionView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(self.reader.clone())
                .child(self.text.clone())
        }
    }

    /// Selectable text drawn again, nothing about its selection changed,
    /// writes neither the window's selection state nor its own: a view
    /// reading them is retained, as it would not be had they changed.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn redrawing_selectable_text_leaves_its_readers_retained(cx: &mut TestAppContext) {
        let renders = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view(|_, cx| ReaderBesideSelectionView {
            text: cx.new(|cx| ToggleSelectionElementView {
                enabled: true,
                selection: TextSelectionHandle::new("text", cx),
            }),
            reader: cx.new(|_| SelectionStateReader {
                renders: renders.clone(),
            }),
        });
        let text = cx.update(|_, cx| view.read(cx).text.clone());
        let redraw = |cx: &mut gpui::VisualTestContext| {
            text.update(cx, |_, cx| cx.notify());
            cx.update(|window, cx| {
                let _ = window.draw(cx);
                window.simulate_next_frame(cx);
            });
            cx.run_until_parked();
        };
        redraw(cx);
        redraw(cx);
        let before = renders.get();
        for _ in 0..4 {
            redraw(cx);
        }
        assert_eq!(renders.get(), before, "the reader rendered again");
    }

    #[gpui::test]
    fn retained_selection_state_releases_and_does_not_resurrect_selection(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| ToggleSelectionElementView {
            enabled: true,
            selection: TextSelectionHandle::new("local", cx),
        });
        let selection = cx.update(|_, cx| view.read(cx).selection.clone());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            selection.set_local_selection(true, cx);
            assert!(TextSelection::has_selection(window, cx));

            window.simulate_next_frame(cx);
            assert!(TextSelection::has_selection(window, cx));
            let _ = window.draw(cx);
            assert!(TextSelection::has_selection(window, cx));
        });
        view.update(cx, |view, cx| {
            view.enabled = false;
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!TextSelection::has_selection(window, cx));
            assert_eq!(TextSelection::selected_text(window, cx), "");
            assert!(!selection.has_local_selection(cx));
        });

        view.update(cx, |view, cx| {
            view.enabled = true;
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(!TextSelection::has_selection(window, cx));
            assert_eq!(TextSelection::selected_text(window, cx), "");
        });
    }

    #[gpui::test]
    fn mounted_selection_element_does_not_keep_an_idle_frame_queue_alive(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SelectionElementOnlyView);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
            assert_eq!(window.simulate_next_frame(cx), 0);
            assert!(live_text_selection_state(window, cx).is_some());
        });
    }

    #[gpui::test]
    fn selection_element_initializes_suppression_and_respects_bubble_suppression(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, _| SelectionElementOnlyView);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_mouse_down(
            point(px(1.), px(1.)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(1.), px(1.)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| {
            assert!(GlobalState::is_text_selection_suppressed(cx));
            assert!(!TextSelection::has_selection(window, cx));
        });
    }

    #[gpui::test]
    fn frame_sweep_keeps_a_participant_registered_before_the_selection_element_paints(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let mut selection_state = WindowSelectionState::default();
            let participant = FakeParticipant::new("painted first", cx);
            participant.register(
                &mut selection_state,
                0.,
                TextSelectionScopeId::default(),
                0,
                cx,
            );
            selection_state.begin(point(px(1.), px(1.)), false, cx);
            selection_state.update(point(px(8.), px(1.)), cx);
            selection_state.end(cx);

            selection_state.finish_frame(cx);

            assert_eq!(selection_state.selected_text(cx), "painted first");
            assert!(participant.selection.snapshot(cx).is_some());
        });
    }

    #[gpui::test]
    fn two_selection_elements_schedule_only_one_post_frame_sweep(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| DoubleSelectionElementView {
            selection: TextSelectionHandle::new("once", cx),
        });
        cx.update(|window, cx| {
            let selection_state = WindowSelectionState::ensure(window, cx);
            let selection = view.read(cx).selection.clone();
            selection_state.update(cx, |selection_state, cx| {
                FakeParticipant { selection }.register(
                    selection_state,
                    0.,
                    TextSelectionScopeId::default(),
                    0,
                    cx,
                );
                selection_state.begin(point(px(1.), px(1.)), false, cx);
                selection_state.update(point(px(8.), px(1.)), cx);
                selection_state.end(cx);
            });

            let _ = window.draw(cx);
            window.simulate_next_frame(cx);

            let items = selection_state.read(cx).copy_items(cx);
            assert_eq!(resolve_copy_items(items, cx), "once");
        });
    }

    #[gpui::test]
    fn duplicate_selection_elements_gate_real_pointer_gestures_and_reentrant_clear(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| DoubleSelectionElementView {
            selection: TextSelectionHandle::new("once", cx),
        });
        let clear_count = Rc::new(Cell::new(0));
        cx.update(|window, cx| {
            let state = WindowSelectionState::ensure(window, cx);
            let state_for_clear = state;
            let count = clear_count.clone();
            let selection = view.read(cx).selection.clone();
            selection
                .subscribe(
                    move |event, cx| {
                        if matches!(event, TextSelectionEvent::Cleared) {
                            count.set(count.get() + 1);
                            let _ = state_for_clear.read(cx).snapshot();
                        }
                    },
                    cx,
                )
                .detach();
            let _ = window.draw(cx);
        });

        cx.simulate_mouse_down(
            point(px(10.), px(10.)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(10.), px(10.)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_down(
            point(px(70.), px(10.)),
            MouseButton::Left,
            gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        cx.simulate_mouse_up(
            point(px(70.), px(10.)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| assert!(TextSelection::has_selection(window, cx)));

        cx.simulate_mouse_down(
            point(px(15.), px(10.)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(85.), px(10.)),
            Some(MouseButton::Left),
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(85.), px(10.)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| assert!(TextSelection::has_selection(window, cx)));
        assert_eq!(clear_count.get(), 3);
    }

    #[gpui::test]
    fn selection_layer_ends_a_mouse_gesture_when_the_release_is_lost(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["alpha bravo charlie delta"], cx)
            .pop()
            .unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| DoubleSelectionElementView {
            selection: TextSelectionHandle::new("", cx),
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let selection = view.read(cx).selection.clone();
            selection.update_runs(&[text_run(0, text.clone(), layout.clone())], cx);
        });
        let start = layout.position_for_index(1).unwrap();
        let selected_to = layout.position_for_index(7).unwrap();
        let beyond = layout.position_for_index(18).unwrap();
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(selected_to, MouseButton::Left, gpui::Modifiers::default());
        let before = cx.update(|_, cx| {
            let snapshot = view.read(cx).selection.snapshot(cx).unwrap();
            assert!(snapshot.is_selecting());
            (snapshot.anchor(), snapshot.cursor())
        });
        // No MouseUp: its delivery was consumed by a compositor resize grab.
        cx.simulate_mouse_move(beyond, None, gpui::Modifiers::default());
        cx.update(|_, cx| {
            let snapshot = view.read(cx).selection.snapshot(cx).unwrap();
            assert!(!snapshot.is_selecting());
            assert_eq!((snapshot.anchor(), snapshot.cursor()), before);
        });
    }

    /// On Windows, the press that activates a window reaches it before the
    /// activation does, and GPUI reports an activation as a bounds change (#5353).
    #[gpui::test]
    fn selection_layer_keeps_a_drag_that_activates_the_window(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["alpha bravo charlie delta"], cx)
            .pop()
            .unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| DoubleSelectionElementView {
            selection: TextSelectionHandle::new("", cx),
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let selection = view.read(cx).selection.clone();
            selection.update_runs(&[text_run(0, text.clone(), layout.clone())], cx);
        });
        cx.deactivate_window();
        let start = layout.position_for_index(1).unwrap();
        let selected_to = layout.position_for_index(7).unwrap();
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|window, _| {
            assert!(!window.is_window_active());
            window.activate_window();
        });
        cx.run_until_parked();
        cx.simulate_mouse_move(selected_to, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|window, cx| {
            assert!(window.is_window_active());
            let snapshot = view.read(cx).selection.snapshot(cx).unwrap();
            assert!(snapshot.is_selecting());
            assert_ne!(snapshot.anchor(), snapshot.cursor());
        });

        // A new size still ends the drag: its release may be lost.
        let size = cx.update(|window, _| window.bounds().size);
        cx.simulate_resize(gpui::size(size.width + px(10.), size.height));
        cx.update(|_, cx| {
            assert!(!view.read(cx).selection.snapshot(cx).unwrap().is_selecting());
        });
    }

    #[gpui::test]
    fn selection_layer_ends_when_a_control_consumes_the_release(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["alpha bravo charlie delta"], cx)
            .pop()
            .unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| MouseUpConsumingView {
            selection: TextSelectionHandle::new("", cx),
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let selection = view.read(cx).selection.clone();
            selection.update_runs(&[text_run(0, text.clone(), layout.clone())], cx);
        });
        let start = layout.position_for_index(1).unwrap();
        let selected_to = layout.position_for_index(7).unwrap();
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(selected_to, MouseButton::Left, gpui::Modifiers::default());
        let before = cx.update(|_, cx| {
            let snapshot = view.read(cx).selection.snapshot(cx).unwrap();
            assert!(snapshot.is_selecting());
            (snapshot.anchor(), snapshot.cursor())
        });
        // The control under the pointer stops the release from bubbling.
        cx.simulate_mouse_up(selected_to, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|_, cx| {
            let snapshot = view.read(cx).selection.snapshot(cx).unwrap();
            assert!(!snapshot.is_selecting());
            assert_eq!((snapshot.anchor(), snapshot.cursor()), before);
        });
    }

    #[gpui::test]
    fn selection_layer_ignores_presses_on_the_native_window_frame(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["alpha bravo charlie delta"], cx)
            .pop()
            .unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| DoubleSelectionElementView {
            selection: TextSelectionHandle::new("", cx),
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let selection = view.read(cx).selection.clone();
            selection.update_runs(&[text_run(0, text.clone(), layout.clone())], cx);
        });
        let start = layout.position_for_index(1).unwrap();
        let selected_to = layout.position_for_index(7).unwrap();
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(selected_to, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(selected_to, MouseButton::Left, gpui::Modifiers::default());
        let selected = cx.update(|_, cx| {
            let snapshot = view.read(cx).selection.snapshot(cx).unwrap();
            (snapshot.anchor(), snapshot.cursor())
        });
        // A press on the native title bar arrives above the client area and
        // the move loop swallows its release.
        let title_bar = point(start.x, px(-12.));
        cx.simulate_mouse_down(title_bar, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(selected_to, None, gpui::Modifiers::default());
        cx.update(|_, cx| {
            let snapshot = view.read(cx).selection.snapshot(cx).unwrap();
            assert!(!snapshot.is_selecting());
            assert_eq!((snapshot.anchor(), snapshot.cursor()), selected);
        });
    }

    #[gpui::test]
    fn selection_layer_handles_real_double_and_triple_click_events(cx: &mut TestAppContext) {
        let (text, layout) = laid_out_runs(&["alpha beta"], cx).pop().unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| DoubleSelectionElementView {
            selection: TextSelectionHandle::new("", cx),
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            let selection = view.read(cx).selection.clone();
            selection.resolve_content_key_with(|_, _| Some(TextSelectionContentKey::new(17)), cx);
            selection.update_runs(&[text_run(0, text.clone(), layout.clone())], cx);
        });

        let position = layout.position_for_index(7).unwrap();
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count: 2,
        });
        cx.update(|window, cx| {
            let selection = view.read(cx).selection.clone();
            selection.update_runs(&[text_run(0, text.clone(), layout.clone())], cx);
            assert_eq!(TextSelection::selected_text(window, cx), "beta");
            let snapshot = selection.snapshot(cx).unwrap();
            assert_eq!(
                snapshot.anchor().content_key(),
                Some(TextSelectionContentKey::new(17))
            );
            assert_eq!(
                snapshot.cursor().content_key(),
                Some(TextSelectionContentKey::new(17))
            );
        });

        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count: 3,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count: 3,
        });
        cx.update(|window, cx| {
            let selection = view.read(cx).selection.clone();
            selection.update_runs(&[text_run(0, text, layout)], cx);
            assert_eq!(TextSelection::selected_text(window, cx), "alpha beta");
        });
    }

    /// Each text a [`crate::SelectableText`] of its own, one below the other.
    struct SelectableTextsView {
        texts: Vec<&'static str>,
    }

    impl Render for SelectableTextsView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(TextSelectionLayer)
                .child(
                    div()
                        .w(px(400.))
                        .children(self.texts.iter().enumerate().map(|(ix, text)| {
                            crate::SelectableText::new(("text", ix), *text)
                                .document_order(ix as u64)
                        })),
                )
        }
    }

    /// Two texts contained together, then one contained on its own.
    struct ContainedTextsView;

    impl Render for ContainedTextsView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = |ix: usize, text: &'static str| {
                crate::SelectableText::new(("text", ix), text).document_order(ix as u64)
            };
            div().size_full().child(TextSelectionLayer).child(
                div()
                    .w(px(400.))
                    .child(
                        div()
                            .child(text(0, "alpha"))
                            .child(text(1, "beta"))
                            .contain_text_selection("first"),
                    )
                    .child(
                        div()
                            .child(text(2, "gamma"))
                            .contain_text_selection("second"),
                    ),
            )
        }
    }

    #[gpui::test]
    fn a_drag_stays_in_the_element_containing_its_start(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| ContainedTextsView);
        painted_selection(cx);

        press_at("alpha", 0, 1, false, cx);
        assert_eq!(drag_to("beta", 2, cx), "alpha\nbe");
        assert_eq!(drag_to("gamma", 3, cx), "alpha\nbeta");
        release(1, cx);
        assert_eq!(painted_selection(cx), "alpha\nbeta");

        press_at("gamma", 3, 1, false, cx);
        assert_eq!(drag_to("alpha", 0, cx), "gam");
        release(1, cx);
        assert_eq!(painted_selection(cx), "gam");
    }

    /// Two contained panes side by side, the left text lower than the right,
    /// the right one's content occluding what is under it.
    struct SideBySidePanesView;

    impl Render for SideBySidePanesView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = |ix: usize, text: &'static str| {
                crate::SelectableText::new(("text", ix), text).document_order(ix as u64)
            };
            div().size_full().child(TextSelectionLayer).child(
                div()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .w(px(200.))
                            .h(px(200.))
                            .pt(px(40.))
                            .child(text(0, "left pane"))
                            .contain_text_selection("left"),
                    )
                    .child(
                        div()
                            .w(px(200.))
                            .h(px(200.))
                            .child(div().size_full().occlude().child(text(1, "right pane")))
                            .contain_text_selection("right"),
                    ),
            )
        }
    }

    fn press_at_point(position: Point<Pixels>, cx: &mut gpui::VisualTestContext) {
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        });
    }

    #[gpui::test]
    fn a_blank_press_in_a_contained_element_stays_in_it(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SideBySidePanesView);
        painted_selection(cx);

        // Below the right pane's text: anchored at its end, not at the
        // left pane's text, whose top is the nearest above the press.
        press_at_point(point(px(300.), px(150.)), cx);
        assert_eq!(drag_to("right pane", 3, cx), "ht pane");
        assert_eq!(drag_to("left pane", 3, cx), "");
        release(1, cx);

        // Beside the left pane's text, above it.
        press_at_point(point(px(150.), px(10.)), cx);
        assert_eq!(drag_to("left pane", 4, cx), "left");
        assert_eq!(drag_to("right pane", 3, cx), "");
        release(1, cx);
    }

    #[gpui::test]
    fn a_shift_click_after_a_double_click_stays_out_of_other_panes(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SideBySidePanesView);
        painted_selection(cx);

        press_at("left pane", 1, 2, false, cx);
        release(2, cx);
        assert_eq!(painted_selection(cx), "left");

        press_at("right pane", 7, 1, true, cx);
        release(1, cx);
        assert_eq!(painted_selection(cx), "");
    }

    /// Uncontained text around a contained element.
    struct TextAroundContainedView;

    impl Render for TextAroundContainedView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = |ix: usize, text: &'static str| {
                crate::SelectableText::new(("text", ix), text).document_order(ix as u64)
            };
            div().size_full().child(TextSelectionLayer).child(
                div()
                    .w(px(400.))
                    .child(text(0, "before"))
                    .child(
                        div()
                            .pb(px(40.))
                            .child(text(1, "inside"))
                            .contain_text_selection("contained"),
                    )
                    .child(div().h(px(40.)))
                    .child(text(2, "after")),
            )
        }
    }

    #[gpui::test]
    fn a_drag_from_outside_never_reaches_contained_text(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| TextAroundContainedView);
        painted_selection(cx);

        press_at("before", 0, 1, false, cx);
        assert_eq!(drag_to("inside", 3, cx), "before");
        assert_eq!(drag_to("after", 3, cx), "before\naft");
        release(1, cx);
        assert_eq!(painted_selection(cx), "before\naft");

        // On the uncontained blank space between the contained element and
        // `after`: anchored at the end of `before`, the uncontained text
        // above, not in the contained text right above the press.
        let gap = cx.update(|window, cx| {
            let after = painted_position("after", 0, window, cx);
            point(after.x, after.y - px(20.))
        });
        press_at_point(gap, cx);
        assert_eq!(drag_to("inside", 3, cx), "");
        assert_eq!(drag_to("after", 3, cx), "aft");
        release(1, cx);

        // From the contained text, a drag never leaves it.
        press_at("inside", 0, 1, false, cx);
        assert_eq!(drag_to("after", 3, cx), "inside");
        // Above it, the cursor goes to its start.
        assert_eq!(drag_to("before", 2, cx), "");
        release(1, cx);
    }

    #[gpui::test]
    fn a_shift_click_in_another_contained_element_starts_over(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| ContainedTextsView);
        painted_selection(cx);

        press_at("alpha", 0, 1, false, cx);
        release(1, cx);
        press_at("beta", 2, 1, true, cx);
        release(1, cx);
        assert_eq!(painted_selection(cx), "alpha\nbe");

        press_at("gamma", 3, 1, true, cx);
        assert_eq!(painted_selection(cx), "");
        assert_eq!(drag_to("gamma", 1, cx), "am");
        release(1, cx);
        assert_eq!(painted_selection(cx), "am");
    }

    /// A contained element inside another.
    struct NestedContainedView;

    impl Render for NestedContainedView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = |ix: usize, text: &'static str| {
                crate::SelectableText::new(("text", ix), text).document_order(ix as u64)
            };
            div().size_full().child(TextSelectionLayer).child(
                div()
                    .w(px(400.))
                    .child(text(0, "outer one"))
                    .child(
                        div()
                            .pb(px(40.))
                            .child(text(1, "inner"))
                            .contain_text_selection("inner"),
                    )
                    .child(text(2, "outer two"))
                    .contain_text_selection("outer"),
            )
        }
    }

    #[gpui::test]
    fn nested_contained_elements_keep_their_own_text(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| NestedContainedView);
        painted_selection(cx);

        // The inner element's text is left out of a selection across it.
        press_at("outer one", 0, 1, false, cx);
        assert_eq!(drag_to("outer two", 3, cx), "outer one\nout");
        release(1, cx);

        press_at("inner", 0, 1, false, cx);
        assert_eq!(drag_to("outer two", 3, cx), "inner");
        release(1, cx);

        // Blank space in the inner element, below its text.
        let blank = cx.update(|window, cx| {
            let inner = painted_position("inner", 2, window, cx);
            point(inner.x, inner.y + px(25.))
        });
        press_at_point(blank, cx);
        assert_eq!(drag_to("inner", 2, cx), "ner");
        assert_eq!(drag_to("outer one", 0, cx), "inner");
        release(1, cx);
    }

    /// The middle of the character at `index` of `text`, as it was painted.
    fn painted_position(text: &str, index: usize, window: &Window, cx: &App) -> Point<Pixels> {
        let state = WindowSelectionState::existing(window, cx).unwrap();
        let participants = state.read(cx).participants.borrow();
        participants
            .values()
            .filter_map(|registration| registration.participant.upgrade())
            .find_map(|participant| {
                let runs = participant.read(cx).runs.borrow();
                let run = runs.iter().find(|run| run.text.as_ref() == text)?;
                let position = run.layout.position_for_index(index)?;
                Some(point(
                    position.x + px(1.),
                    position.y + run.layout.line_height() / 2.,
                ))
            })
            .unwrap()
    }

    /// Presses the left button `click_count` times at the character `index`
    /// of `text`, and returns where.
    fn press_at(
        text: &str,
        index: usize,
        click_count: usize,
        shift: bool,
        cx: &mut gpui::VisualTestContext,
    ) -> Point<Pixels> {
        let position = cx.update(|window, cx| painted_position(text, index, window, cx));
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: gpui::Modifiers {
                shift,
                ..Default::default()
            },
            button: MouseButton::Left,
            click_count,
            first_mouse: false,
        });
        position
    }

    /// Drags the pressed button to the character `index` of `text`, and
    /// returns the text selected there.
    fn drag_to(text: &str, index: usize, cx: &mut gpui::VisualTestContext) -> String {
        let position = cx.update(|window, cx| painted_position(text, index, window, cx));
        cx.simulate_event(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: gpui::Modifiers::default(),
        });
        painted_selection(cx)
    }

    fn release(click_count: usize, cx: &mut gpui::VisualTestContext) {
        let position = cx.update(|window, _| window.mouse_position());
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count,
        });
    }

    fn painted_selection(cx: &mut gpui::VisualTestContext) -> String {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            TextSelection::selected_text(window, cx)
        })
    }

    #[gpui::test]
    fn double_click_drag_extends_the_selection_by_words(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SelectableTextsView {
            texts: vec!["one two three", "four five six"],
        });
        painted_selection(cx);

        press_at("one two three", 5, 2, false, cx);
        assert_eq!(painted_selection(cx), "two");
        assert_eq!(drag_to("one two three", 9, cx), "two three");
        // Backward, the whole of the word the drag started from stays.
        assert_eq!(drag_to("one two three", 1, cx), "one two");
        assert_eq!(drag_to("four five six", 6, cx), "two three\nfour five");
        release(2, cx);
        assert_eq!(painted_selection(cx), "two three\nfour five");
    }

    #[gpui::test]
    fn a_press_without_a_release_does_not_keep_a_stale_selection(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SelectableTextsView {
            texts: vec!["one two three", "four five six"],
        });
        painted_selection(cx);

        press_at("one two three", 0, 1, false, cx);
        assert_eq!(drag_to("one two three", 7, cx), "one two");

        press_at("four five six", 2, 1, false, cx);
        release(1, cx);
        assert_eq!(painted_selection(cx), "");
    }

    #[gpui::test]
    fn triple_click_drag_extends_the_selection_by_lines(cx: &mut TestAppContext) {
        let text = "first line\nsecond line\nthird line";
        let (_, cx) = cx.add_window_view(|_, _| SelectableTextsView { texts: vec![text] });
        painted_selection(cx);

        press_at(text, 13, 3, false, cx);
        assert_eq!(painted_selection(cx), "second line");
        assert_eq!(drag_to(text, 25, cx), "second line\nthird line");
        assert_eq!(drag_to(text, 2, cx), "first line\nsecond line");
        release(3, cx);
        assert_eq!(painted_selection(cx), "first line\nsecond line");
    }

    #[gpui::test]
    fn shift_click_after_a_double_click_extends_by_words(cx: &mut TestAppContext) {
        let text = "one two three";
        let (_, cx) = cx.add_window_view(|_, _| SelectableTextsView { texts: vec![text] });
        painted_selection(cx);

        press_at(text, 5, 2, false, cx);
        release(2, cx);
        press_at(text, 9, 1, true, cx);
        release(1, cx);
        assert_eq!(painted_selection(cx), "two three");
        press_at(text, 1, 1, true, cx);
        release(1, cx);
        assert_eq!(painted_selection(cx), "one two");

        // A plain click ends the word selection: a drag from it is by characters.
        press_at(text, 5, 1, false, cx);
        assert_eq!(drag_to(text, 9, cx), "wo t");
        release(1, cx);
    }

    /// A view showing selectable text, counting its renders.
    #[cfg(feature = "gpui-fast")]
    struct CountedTextView {
        renders: Rc<Cell<usize>>,
    }

    #[cfg(feature = "gpui-fast")]
    impl Render for CountedTextView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div()
                .w(px(400.))
                .child(crate::SelectableText::new("counted", "Hello"))
        }
    }

    #[cfg(feature = "gpui-fast")]
    struct LayerOverCountedView {
        text: Entity<CountedTextView>,
        tick: usize,
    }

    #[cfg(feature = "gpui-fast")]
    impl Render for LayerOverCountedView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(self.tick.to_string())
                .child(self.text.clone())
                .child(TextSelectionLayer)
        }
    }

    /// The selection layer runs on every frame. It must not mark the state
    /// every selectable text reads as written once it has subscribed, or a
    /// retained view showing selectable text is built again on every frame.
    /// The layer is drawn after the text, so its write follows the read.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn the_selection_layer_leaves_views_with_selectable_text_retained(cx: &mut TestAppContext) {
        let renders = Rc::new(Cell::new(0));
        let (outer, cx) = cx.add_window_view({
            let renders = renders.clone();
            move |_, cx| LayerOverCountedView {
                text: cx.new(|_| CountedTextView { renders }),
                tick: 0,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let rendered = renders.get();
        for tick in 1..=3 {
            cx.update(|window, cx| {
                outer.update(cx, |outer, cx| {
                    outer.tick = tick;
                    cx.notify();
                });
                window.draw(cx).clear(cx);
            });
        }
        assert_eq!(renders.get(), rendered, "the text view was built again");
    }

    /// A participant's bounds and document order, for the tests of where a
    /// drag beside a row ends.
    #[derive(Clone, Copy, Debug)]
    struct Placed {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        order: u64,
        /// What an element clipping it leaves of the window: `(x, y,
        /// width, height)`.
        clip: Option<(f32, f32, f32, f32)>,
    }

    const fn placed(x: f32, y: f32, width: f32, height: f32, order: u64) -> Placed {
        Placed {
            x,
            y,
            width,
            height,
            order,
            clip: None,
        }
    }

    impl Placed {
        const fn clipped(self, x: f32, y: f32, width: f32, height: f32) -> Self {
            Self {
                clip: Some((x, y, width, height)),
                ..self
            }
        }

        fn bounds(&self) -> Bounds<Pixels> {
            Bounds::new(
                point(px(self.x), px(self.y)),
                size(px(self.width), px(self.height)),
            )
        }

        fn clip(&self) -> Bounds<Pixels> {
            // Unclipped, the window's.
            let (x, y, width, height) = self.clip.unwrap_or((-1e4, -1e4, 2e4, 2e4));
            Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
        }

        /// What shows of it, `(left, top, right, bottom)`, worked out
        /// apart from [`visible_bounds`].
        fn shown(&self) -> Option<(f32, f32, f32, f32)> {
            let Some((x, y, width, height)) = self.clip else {
                return Some((self.x, self.y, self.x + self.width, self.y + self.height));
            };
            let axis = |start: f32, size: f32, clip: f32, clip_size: f32| {
                let (from, to) = (start.max(clip), (start + size).min(clip + clip_size));
                let shows = if size > 0. {
                    to > from
                } else {
                    start >= clip && start < clip + clip_size
                };
                shows.then_some((from, to))
            };
            let (left, right) = axis(self.x, self.width, x, width)?;
            let (top, bottom) = axis(self.y, self.height, y, height)?;
            Some((left, top, right, bottom))
        }
    }

    /// A selection state with a participant at each of `layout`.
    fn placed_participants(
        layout: &[Placed],
        cx: &mut gpui::App,
    ) -> (WindowSelectionState, Vec<TextSelectionHandle>) {
        let state = WindowSelectionState::default();
        let handles = layout
            .iter()
            .enumerate()
            .map(|(index, placed)| {
                let handle = TextSelectionHandle::new(&format!("p{index}"), cx);
                let bounds = placed.bounds();
                state.register_quietly(
                    &handle,
                    TextSelectionRegistration::new(
                        Hitbox {
                            id: HitboxId::placeholder(),
                            bounds,
                            content_mask: ContentMask {
                                bounds: placed.clip(),
                            },
                            behavior: HitboxBehavior::Normal,
                        },
                        bounds,
                    )
                    .with_document_order(placed.order)
                    .with_text_bounds(vec![bounds]),
                );
                handle
            })
            .collect();
        (state, handles)
    }

    /// The index in `handles` of the participant a pointer at `(x, y)` ends at.
    fn ends_at(
        state: &mut WindowSelectionState,
        handles: &[TextSelectionHandle],
        x: f32,
        y: f32,
        cx: &gpui::App,
    ) -> Option<usize> {
        let endpoint = state.endpoint(point(px(x), px(y)), None, None, cx);
        let id = endpoint.entity_id()?;
        handles.iter().position(|handle| handle.0.entity_id() == id)
    }

    /// Where a pointer at `(x, y)` ends, worked out apart from
    /// [`WindowSelectionState::endpoint`]: by sorting instead of a single
    /// pass, and with the ties spelled out.
    fn modeled_end(layout: &[Placed], x: f32, y: f32) -> Option<usize> {
        let bottom = |placed: &Placed| placed.y + placed.height;
        let indexes = 0..layout.len();
        // On a participant: the smallest, then the first.
        if let Some(hit) = indexes
            .clone()
            .filter(|&i| {
                let placed = &layout[i];
                x >= placed.x && x < placed.x + placed.width && y >= placed.y && y < bottom(placed)
            })
            .min_by(|&a, &b| {
                let area = |i: usize| layout[i].width * layout[i].height;
                area(a)
                    .total_cmp(&area(b))
                    .then(layout[a].order.cmp(&layout[b].order))
            })
        {
            return Some(hit);
        }
        let above: Vec<usize> = indexes.clone().filter(|&i| layout[i].y <= y).collect();
        if above.is_empty() {
            return indexes.min_by(|&a, &b| {
                layout[a]
                    .y
                    .total_cmp(&layout[b].y)
                    .then(layout[a].order.cmp(&layout[b].order))
            });
        }
        let mut by_top = above.clone();
        by_top.sort_by(|&a, &b| {
            layout[b]
                .y
                .total_cmp(&layout[a].y)
                .then(layout[a].order.cmp(&layout[b].order))
        });
        let lowest = by_top[0];
        // What shows of each counts; of `lowest`, all of it when nothing does.
        let lowest_placed = layout[lowest];
        let (_, row_top, _, row_bottom) = lowest_placed.shown().unwrap_or((
            lowest_placed.x,
            lowest_placed.y,
            lowest_placed.x + lowest_placed.width,
            bottom(&lowest_placed),
        ));
        let shown: Vec<Option<(f32, f32, f32, f32)>> = layout.iter().map(Placed::shown).collect();
        let row: Vec<usize> = above
            .into_iter()
            .filter(|&i| {
                let Some((_, top, _, bottom)) = shown[i] else {
                    return false;
                };
                let overlap = bottom.min(row_bottom) - top.max(row_top);
                overlap >= (bottom - top).min(row_bottom - row_top) / 2.
            })
            .collect();
        let left_of = |i: usize| shown[i].unwrap().0;
        let right_of = |i: usize| shown[i].unwrap().2;
        let top_of = |i: usize| shown[i].unwrap().1;
        // Equals: the lowest participant first, then the lower, then the
        // first in document order.
        // Equals: the lowest participant first, then the lower, then the
        // first in document order.
        let rank = |i: usize| {
            (
                i != lowest,
                std::cmp::Reverse(px(top_of(i))),
                layout[i].order,
            )
        };
        let best = |mut candidates: Vec<usize>, nearness: &dyn Fn(usize) -> f32| {
            candidates.sort_by(|&a, &b| {
                nearness(b)
                    .total_cmp(&nearness(a))
                    .then_with(|| rank(a).cmp(&rank(b)))
            });
            candidates.first().copied()
        };
        let under = best(
            row.iter()
                .copied()
                .filter(|&i| left_of(i) <= x && x <= right_of(i))
                .collect(),
            &|_| 0.,
        );
        let left = best(
            row.iter().copied().filter(|&i| right_of(i) < x).collect(),
            &right_of,
        );
        let right = best(
            row.iter().copied().filter(|&i| left_of(i) > x).collect(),
            &|i| -left_of(i),
        );
        Some(match (under, left, right) {
            (Some(under), _, _) => under,
            (None, Some(left), Some(right)) => {
                if layout[left].order < layout[right].order {
                    left
                } else {
                    let to_left = x - right_of(left);
                    let to_right = left_of(right) - x;
                    if to_left < to_right || (to_left == to_right && rank(left) < rank(right)) {
                        left
                    } else {
                        right
                    }
                }
            }
            (None, Some(only), None) | (None, None, Some(only)) => only,
            (None, None, None) => lowest,
        })
    }

    #[gpui::test]
    fn a_drag_beside_a_row_ends_at_the_participant_it_reaches(cx: &mut TestAppContext) {
        // (layout, pointer, the participant it ends at, what the case is)
        let row = [
            placed(50., 0., 100., 20., 0),
            placed(150., 0., 100., 20., 1),
            placed(250., 0., 100., 20., 2),
            placed(50., 20., 100., 20., 3),
            placed(150., 20., 100., 20., 4),
            placed(250., 20., 100., 20., 5),
        ];
        let gaps = [
            placed(0., 0., 80., 20., 0),
            placed(100., 0., 80., 20., 1),
            placed(200., 0., 80., 20., 2),
        ];
        let reversed = [
            placed(200., 0., 80., 20., 0),
            placed(100., 0., 80., 20., 1),
            placed(0., 0., 80., 20., 2),
        ];
        // Two blocks of five lines side by side.
        let columns = [placed(0., 0., 80., 50., 0), placed(100., 0., 80., 50., 1)];
        // A card beside three rows that begin below its top.
        let card = [
            placed(0., 0., 80., 60., 0),
            placed(100., 5., 80., 20., 1),
            placed(100., 25., 80., 20., 2),
            placed(100., 45., 80., 20., 3),
        ];
        // Large and small text on one baseline.
        let baseline = [placed(0., 0., 100., 30., 0), placed(100., 12., 60., 14., 1)];
        // One line overlapping the next by a pixel.
        let overlapping = [placed(0., 0., 100., 21., 0), placed(0., 20., 100., 20., 1)];
        let indented = [placed(20., 0., 100., 21., 0), placed(0., 20., 100., 20., 1)];
        // A reply on the left, then a bubble on the right.
        let chat = [
            placed(0., 0., 200., 40., 0),
            placed(300., 50., 100., 20., 1),
        ];
        let zero_height = [placed(0., 0., 100., 20., 0), placed(100., 10., 100., 0., 1)];
        // Reversed, the left one a little lower.
        let uneven = [placed(200., 0., 80., 20., 0), placed(100., 2., 80., 20., 1)];
        // A narrow participant over the right part of a wide one.
        let nested = [placed(0., 0., 150., 20., 0), placed(100., 0., 20., 20., 1)];
        // Lines in a scroll area 60 high, a row under it level with the
        // hidden third line, and the same with the area 40 high.
        let scroll_area = |height: f32| {
            let mut layout: Vec<Placed> = (0..6)
                .map(|line| {
                    placed(0., line as f32 * 30., 300., 30., line).clipped(0., 0., 300., height)
                })
                .collect();
            layout.extend([
                placed(0., height, 100., 30., 6),
                placed(100., height, 100., 30., 7),
            ]);
            layout
        };
        let (scroll_area, short_scroll_area) = (scroll_area(60.), scroll_area(40.));
        let scroll_area_alone = &scroll_area[..6];
        // A row in a box 150 wide, and a clipped line beside a pane.
        let clipped_row: Vec<Placed> = (0..4)
            .map(|i| placed(i as f32 * 100., 0., 100., 30., i).clipped(0., 0., 150., 30.))
            .collect();
        let panes = [
            placed(0., 0., 300., 30., 0).clipped(0., 0., 150., 30.),
            placed(150., 2., 60., 30., 1),
        ];
        let flat_in = |clip_height: f32| {
            [
                placed(0., 0., 100., 20., 0),
                placed(100., 10., 100., 0., 1).clipped(0., 0., 300., clip_height),
            ]
        };
        let (flat_inside, flat_on_edge) = (flat_in(30.), flat_in(10.));
        // Under the pointer's x, one shown from lower down than the lowest.
        let shown_lower = [
            placed(0., 5., 100., 30., 0).clipped(0., 12., 100., 100.),
            placed(0., 10., 100., 20., 1),
        ];
        let cases: &[(&[Placed], (f32, f32), Option<usize>, &str)] = &[
            (
                &scroll_area,
                (320., 75.),
                Some(7),
                "beside a row level with a hidden line",
            ),
            (
                &short_scroll_area,
                (500., 55.),
                Some(7),
                "beside a row under a cut line",
            ),
            (
                scroll_area_alone,
                (150., 120.),
                Some(4),
                "below a scroll area, its hidden line",
            ),
            (&clipped_row, (400., 15.), Some(1), "right of a clipped row"),
            (
                &panes,
                (400., 15.),
                Some(1),
                "right of a pane beside a clipped line",
            ),
            (
                &flat_inside,
                (300., 10.),
                Some(1),
                "no height, inside its clip",
            ),
            (
                &shown_lower,
                (50., 40.),
                Some(1),
                "the lowest before one shown lower",
            ),
            (
                &flat_on_edge,
                (300., 10.),
                Some(0),
                "no height, on its clip's far edge",
            ),
            (&row, (360., 10.), Some(2), "right of the row"),
            (&row, (500., 10.), Some(2), "far right of the row"),
            (&row, (10., 10.), Some(0), "left of the row"),
            (&row, (360., 30.), Some(5), "right of the second row"),
            (&row, (10., 30.), Some(3), "left of the second row"),
            (
                &row,
                (200., 100.),
                Some(4),
                "below the rows, under a participant",
            ),
            (&row, (500., 100.), Some(5), "below the rows, to the right"),
            (&gaps, (90., 10.), Some(0), "gap after the first"),
            (&gaps, (190., 10.), Some(1), "gap after the second"),
            (&gaps, (190., 30.), Some(1), "below the gap"),
            (
                &reversed,
                (195., 10.),
                Some(0),
                "reversed gap, nearer the right",
            ),
            (
                &reversed,
                (185., 10.),
                Some(1),
                "reversed gap, nearer the left",
            ),
            (&reversed, (400., 10.), Some(0), "right of a reversed row"),
            (&reversed, (-10., 10.), Some(2), "left of a reversed row"),
            (&columns, (95., 25.), Some(0), "between blocks of lines"),
            (
                &columns,
                (99., 25.),
                Some(0),
                "between blocks, nearer the right",
            ),
            (
                &card,
                (90., 30.),
                Some(0),
                "beside a card, rows to its right",
            ),
            (
                &card,
                (300., 30.),
                Some(2),
                "right of the rows beside a card",
            ),
            (
                &baseline,
                (300., 20.),
                Some(1),
                "after small text on a baseline",
            ),
            (&baseline, (300., 5.), Some(0), "above the small text's top"),
            (&overlapping, (200., 30.), Some(1), "a pixel of overlap"),
            (
                &indented,
                (200., 30.),
                Some(1),
                "a pixel of overlap, indented",
            ),
            (&chat, (250., 60.), Some(1), "left of a bubble"),
            (&chat, (250., 45.), Some(0), "above a bubble's top"),
            (
                &zero_height,
                (300., 15.),
                Some(1),
                "a participant of no height",
            ),
            (
                &uneven,
                (190., 10.),
                Some(1),
                "midway in a reversed gap, the lower",
            ),
            (
                &nested,
                (200., 10.),
                Some(0),
                "the one whose right edge is nearest",
            ),
        ];
        cx.update(|cx| {
            for (layout, (x, y), expected, case) in cases {
                let (mut state, handles) = placed_participants(layout, cx);
                assert_eq!(
                    ends_at(&mut state, &handles, *x, *y, cx),
                    *expected,
                    "{case}"
                );
                assert_eq!(modeled_end(layout, *x, *y), *expected, "model: {case}");
            }
        });
    }

    #[gpui::test]
    fn a_drag_beside_a_row_skips_participants_out_of_the_selection(cx: &mut TestAppContext) {
        let layout = [
            placed(0., 0., 100., 20., 0),
            placed(100., 0., 100., 20., 1),
            placed(200., 0., 100., 20., 2),
        ];
        cx.update(|cx| {
            let (mut state, handles) = placed_participants(&layout, cx);
            let last = handles[2].0.entity_id();
            state
                .participants
                .get_mut()
                .get_mut(&last)
                .unwrap()
                .scrolled_out = Some(ScrolledOut::out_of(layout[0].bounds()));
            assert_eq!(ends_at(&mut state, &handles, 400., 10., cx), Some(1));

            let (mut state, handles) = placed_participants(&layout, cx);
            state.active_scope = TextSelectionScopeId::from_raw(3);
            let first = handles[0].0.entity_id();
            let registration = &mut state.participants.get_mut().get_mut(&first).unwrap();
            let bounds = registration.registration.bounds;
            registration.registration = Rc::new(
                TextSelectionRegistration::new(
                    Hitbox {
                        id: HitboxId::placeholder(),
                        bounds,
                        content_mask: ContentMask { bounds },
                        behavior: HitboxBehavior::Normal,
                    },
                    bounds,
                )
                .with_scope(state.active_scope),
            );
            assert_eq!(
                ends_at(&mut state, &handles, 400., 10., cx),
                Some(0),
                "only the participant in the active scope"
            );
        });
    }

    /// A random layout of participants, from `seed`.
    fn random_layout(seed: &mut u64) -> Vec<Placed> {
        let mut next = move || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed
        };
        let mut unit = || (next() % 10_000) as f32 / 10_000.;
        let shape = (unit() * 6.) as u32;
        let mut layout = Vec::new();
        let mut y = unit() * 3.;
        match shape {
            // Rows of side by side participants, of uneven heights, tops a
            // few pixels apart, fractional and overlapping, some reversed.
            0..=2 => {
                for _ in 0..1 + (unit() * 5.) as usize {
                    let reversed = shape == 2 && unit() < 0.5;
                    let count = 1 + (unit() * 4.) as usize;
                    let mut x = unit() * 30.;
                    let row_height = 10. + (unit() * 40.).round();
                    let mut row = Vec::new();
                    for _ in 0..count {
                        let width = 20. + unit() * 120.;
                        let height = (row_height * (0.5 + unit() * 0.5)).max(1.);
                        let top = y + (row_height - height) * unit();
                        row.push(placed(x, top, width, height, 0));
                        x += width + (unit() * 30.).round() * (unit() < 0.7) as u8 as f32;
                    }
                    if reversed {
                        row.reverse();
                    }
                    layout.extend(row);
                    y += row_height - (unit() < 0.3) as u8 as f32 + (unit() * 20.).round();
                }
            }
            // A card, with rows to its right.
            3 => {
                let height = 40. + unit() * 80.;
                layout.push(placed(0., y, 80. + unit() * 40., height, 0));
                let mut row_y = y + unit() * 10.;
                while row_y < y + height + 20. {
                    let row_height = 10. + unit() * 20.;
                    layout.push(placed(140., row_y, 40. + unit() * 120., row_height, 0));
                    row_y += row_height + (unit() * 8.).round();
                }
            }
            // A conversation: each turn on the left or the right.
            4 => {
                for _ in 0..2 + (unit() * 5.) as usize {
                    let width = 60. + unit() * 140.;
                    let height = 15. + unit() * 60.;
                    let x = if unit() < 0.5 { 0. } else { 400. - width };
                    layout.push(placed(x, y, width, height, 0));
                    y += height + (unit() * 16.).round();
                }
            }
            // One column of blocks, indented or not.
            _ => {
                for _ in 0..1 + (unit() * 6.) as usize {
                    let height = (unit() * 50.).round();
                    layout.push(placed(
                        (unit() * 3.).floor() * 20.,
                        y,
                        100. + unit() * 200.,
                        height,
                        0,
                    ));
                    y += height - (unit() < 0.2) as u8 as f32 + (unit() * 12.).round();
                }
            }
        }
        // Clips: a cut through, at the side, the half, or all of a few.
        if unit() < 0.5 {
            for _ in 0..1 + (unit() * 2.) as usize {
                let start = (unit() * layout.len() as f32) as usize;
                let end = (start + 1 + (unit() * 4.) as usize).min(layout.len());
                let clipped = &layout[start..end];
                let left = clipped
                    .iter()
                    .map(|placed| placed.x)
                    .fold(f32::MAX, f32::min);
                let top = clipped
                    .iter()
                    .map(|placed| placed.y)
                    .fold(f32::MAX, f32::min);
                let right = clipped
                    .iter()
                    .map(|placed| placed.x + placed.width)
                    .fold(f32::MIN, f32::max);
                let bottom = clipped
                    .iter()
                    .map(|placed| placed.y + placed.height)
                    .fold(f32::MIN, f32::max);
                let (width, height) = (right - left, bottom - top);
                let clip = match (unit() * 4.) as u32 {
                    0 => (left - 5., top, width + 10., (height * unit()).round()),
                    1 => (left, top - 5., width * unit(), height + 10.),
                    2 => (left, top + height * unit() / 2., width, height / 2.),
                    _ => (left, bottom + 5., width, 10.),
                };
                for placed in &mut layout[start..end] {
                    placed.clip = Some(clip);
                }
            }
        }
        // In document order, with a pair now and then sharing one.
        let mut order = 0;
        for placed in &mut layout {
            placed.order = order;
            if unit() < 0.9 {
                order += 1;
            }
        }
        layout
    }

    #[gpui::test]
    fn a_drag_beside_random_rows_ends_where_the_model_does(cx: &mut TestAppContext) {
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        cx.update(|cx| {
            for _ in 0..600 {
                let layout = random_layout(&mut seed);
                let (mut state, handles) = placed_participants(&layout, cx);
                let right = layout
                    .iter()
                    .map(|placed| placed.x + placed.width)
                    .fold(0., f32::max);
                let bottom = layout
                    .iter()
                    .map(|placed| placed.y + placed.height)
                    .fold(0., f32::max);
                for step in 0..40u32 {
                    let x = -10. + (step % 8) as f32 * (right + 30.) / 7. + (step / 8) as f32 * 0.7;
                    let y = -5. + (step * 37 % 41) as f32 * (bottom + 10.) / 40.;
                    let ended = ends_at(&mut state, &handles, x, y, cx);
                    let modeled = modeled_end(&layout, x, y);
                    assert_eq!(
                        ended.map(|i| layout[i].bounds()),
                        modeled.map(|i| layout[i].bounds()),
                        "at ({x}, {y}) in {layout:?}"
                    );
                }
            }
        });
    }
}
