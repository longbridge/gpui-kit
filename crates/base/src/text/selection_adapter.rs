use std::{
    cell::{OnceCell, RefCell},
    ops::{Range, RangeInclusive},
    rc::Rc,
    sync::{Mutex, Weak},
};

use crate::{
    GlobalState, TextSelectionContentKey, TextSelectionCoverage, TextSelectionEndpoint,
    TextSelectionEvent, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun,
    TextSelectionSnapshot,
};
use gpui::{App, Bounds, EntityId, Hitbox, Pixels, Point, WeakEntity, Window};

use super::{
    TextViewState,
    hit_test::PaintedMarker,
    inline::{InlineSelectionProjection, InlineState, state_key},
    inline_object::InlineObjectSelectionProjection,
    node::{BlockNode, CustomBlockSelectionProjection},
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct CachedBlockEndpoint {
    endpoint: TextSelectionEndpoint,
    block_ix: Option<usize>,
}

#[derive(Default)]
struct VirtualBlockSelection {
    anchor: Option<CachedBlockEndpoint>,
    cursor: Option<CachedBlockEndpoint>,
    coverage: TextSelectionCoverage,
    is_selecting: bool,
}

impl VirtualBlockSelection {
    fn update(&mut self, snapshot: Option<TextSelectionSnapshot>, entity_id: EntityId) -> bool {
        let Some(snapshot) = snapshot else {
            let changed = self.anchor.is_some() || self.cursor.is_some();
            *self = Self::default();
            return changed;
        };

        // Origin and scroll changes only alter the window projection. They must
        // not turn a held logical range back into a hit test in reflowed text.
        let changed = self.anchor.map(|cached| cached.endpoint) != Some(snapshot.anchor())
            || self.cursor.map(|cached| cached.endpoint) != Some(snapshot.cursor())
            || self.coverage != snapshot.coverage()
            || self.is_selecting != snapshot.is_selecting();
        self.coverage = snapshot.coverage();
        self.is_selecting = snapshot.is_selecting();

        Self::update_endpoint(&mut self.anchor, snapshot.anchor(), entity_id);
        Self::update_endpoint(&mut self.cursor, snapshot.cursor(), entity_id);
        changed
    }

    fn update_endpoint(
        cached: &mut Option<CachedBlockEndpoint>,
        endpoint: TextSelectionEndpoint,
        entity_id: EntityId,
    ) {
        if cached.is_some_and(|cached| cached.endpoint == endpoint) {
            return;
        }
        let block_ix = (endpoint.entity_id() == Some(entity_id))
            .then(|| endpoint.content_key().map(|key| key.value() as usize))
            .flatten();
        *cached = Some(CachedBlockEndpoint { endpoint, block_ix });
    }

    fn block_range(&self, entity_id: EntityId, last: usize) -> Option<RangeInclusive<usize>> {
        let anchor = self.anchor?;
        let cursor = self.cursor?;
        match self.coverage {
            TextSelectionCoverage::Full => Some(0..=last),
            TextSelectionCoverage::FromStart => Some(0..=anchor.block_ix.or(cursor.block_ix)?),
            TextSelectionCoverage::ToEnd => Some(anchor.block_ix.or(cursor.block_ix)?..=last),
            TextSelectionCoverage::Bounded => {
                if anchor.endpoint.entity_id() != Some(entity_id)
                    || cursor.endpoint.entity_id() != Some(entity_id)
                {
                    return None;
                }
                let (anchor, cursor) = (anchor.block_ix?, cursor.block_ix?);
                Some(anchor.min(cursor)..=anchor.max(cursor))
            }
        }
    }
}

/// TextView's renderer-specific bridge to base-owned window selection.
#[derive(Clone)]
pub(super) struct TextViewSelectionAdapter {
    selection: TextSelectionHandle,
    // Selection endpoints shared with the clipboard callback and selection reports.
    virtual_blocks: Rc<RefCell<VirtualBlockSelection>>,
    /// What the view's text painted this frame, shared by the adapter's
    /// clones. Inlines report it as they paint, through a read of the view's
    /// state: reporting it is not a change of the view.
    frame: Rc<RefCell<PaintedText>>,
    layout_revision: Option<usize>,
}

/// The text a [`TextViewSelectionAdapter`]'s view painted this frame.
#[derive(Default)]
pub(super) struct PaintedText {
    text_bounds: Vec<Bounds<Pixels>>,
    text_runs: Vec<TextSelectionRun>,
    /// Each with the table cell it painted in, if any.
    pub(super) copy_projections: Vec<(CopyProjection, Option<Bounds<Pixels>>)>,
    /// The ends of the selection in the window and the table cell it started
    /// in, looked up by the first text that needs them.
    selection: OnceCell<Option<PaintedSelection>>,
    /// Where the view's content starts in the window.
    content_origin: Point<Pixels>,
    /// The blocks that the selection starts and ends in, while they are out
    /// of view.
    scrolled_out: Vec<ScrolledOutBlock>,
    /// The revision of the document that `scrolled_out` was checked against.
    scrolled_out_revision: usize,
    /// The caret boxes at the first and last selected character painted this
    /// frame, where the touch handles go.
    selection_edges: Option<(Bounds<Pixels>, Bounds<Pixels>)>,
    /// What hit testing reads besides the copy projections, kept only for a
    /// [hit-testable](TextViewState::hit_testable) view.
    pub(super) hit_test: Option<PaintedHitTest>,
}

struct PaintedSelection {
    anchor: Point<Pixels>,
    cursor: Point<Pixels>,
    anchor_cell: Option<Bounds<Pixels>>,
}

/// A block that scrolled out of view, as it last painted. What the selection
/// takes of the block it starts in still changes from there: the rest of the
/// block once it goes on below, and what is before the start if it goes above.
struct ScrolledOutBlock {
    ix: usize,
    content_origin: Point<Pixels>,
    /// None if the block painted no text or object.
    projections: Vec<(CopyProjection, Option<Bounds<Pixels>>)>,
    /// The ends of the selection that was last projected.
    ends: Option<(Point<Pixels>, Point<Pixels>)>,
}

impl ScrolledOutBlock {
    /// Whether the text it painted is still that of its block.
    fn is_current(&self, blocks: &[BlockNode]) -> bool {
        self.projections.first().is_none_or(|(projection, _)| {
            projection
                .key()
                .zip(blocks.get(self.ix))
                .is_some_and(|(key, block)| block.has_state(key))
        })
    }
}

/// The rest of a frame that hit testing reads.
pub(super) struct PaintedHitTest {
    /// Lives as long as the element that painted the view stays in the
    /// window, including frames replayed from a cached view.
    painted: WeakEntity<PaintedMarker>,
    /// The part of the view that showed.
    pub(super) bounds: Bounds<Pixels>,
    /// The revision of the document that was painted.
    revision: usize,
    /// Each image painted, which selects with the text around it and so has
    /// no projection of its own, with the source it was drawn from.
    pub(super) images: Vec<(Bounds<Pixels>, Range<usize>)>,
}

impl PaintedHitTest {
    pub(super) fn new(
        painted: WeakEntity<PaintedMarker>,
        bounds: Bounds<Pixels>,
        revision: usize,
    ) -> Self {
        Self {
            painted,
            bounds,
            revision,
            images: Vec::new(),
        }
    }
}

pub(super) enum CopyProjection {
    Text(InlineSelectionProjection),
    OffscreenText {
        source: Weak<Mutex<InlineState>>,
        bounds: Bounds<Pixels>,
    },
    InlineObject(InlineObjectSelectionProjection),
    CustomBlock(CustomBlockSelectionProjection),
}

impl CopyProjection {
    /// The address of the selection this projects to, while that lives.
    fn key(&self) -> Option<usize> {
        match self {
            Self::Text(projection) => projection.source_key(),
            Self::OffscreenText { source, .. } => source.upgrade().map(|source| state_key(&source)),
            Self::InlineObject(projection) => projection.key(),
            Self::CustomBlock(projection) => Some(projection.key()),
        }
    }

    fn reset(&self) {
        match self {
            Self::Text(projection) => projection.reset(),
            Self::OffscreenText { source, .. } => {
                if let Some(source) = source.upgrade()
                    && let Ok(mut state) = source.lock()
                {
                    state.selection = None;
                }
            }
            _ => {}
        }
    }

    fn project(&self, start: Point<Pixels>, end: Point<Pixels>) {
        match self {
            Self::Text(projection) => projection.project(start, end),
            Self::OffscreenText { source, bounds } => {
                // Only a flow completely between the two endpoints can be
                // selected without knowing the shaped glyph positions.
                if start.y.min(end.y) <= bounds.top()
                    && start.y.max(end.y) >= bounds.bottom()
                    && let Some(source) = source.upgrade()
                    && let Ok(mut state) = source.lock()
                {
                    state.selection = Some(crate::input::Selection::new(0, state.text.len()));
                }
            }
            Self::InlineObject(projection) => projection.project(start, end),
            Self::CustomBlock(projection) => projection.project(start, end),
        }
    }

    /// Selects nothing: the selection started in a table cell this is not in.
    fn deselect(&self) {
        match self {
            Self::Text(_) | Self::OffscreenText { .. } => self.reset(),
            Self::InlineObject(projection) => projection.deselect(),
            Self::CustomBlock(projection) => projection.deselect(),
        }
    }
}

/// Selects what is between `start` and `end`, only in `anchor_cell` if the
/// selection started in a table cell.
fn project_all(
    projections: &[(CopyProjection, Option<Bounds<Pixels>>)],
    (start, end): (Point<Pixels>, Point<Pixels>),
    anchor_cell: Option<Bounds<Pixels>>,
) {
    for (projection, _) in projections {
        projection.reset();
    }
    for (projection, cell) in projections {
        match crate::global_state::confine_to_cell(
            anchor_cell.map(|bounds| (start, bounds)),
            *cell,
            start,
            end,
        ) {
            Some((start, end)) => projection.project(start, end),
            None => projection.deselect(),
        }
    }
}

impl TextViewSelectionAdapter {
    pub(super) fn new(view: WeakEntity<TextViewState>, cx: &mut App) -> Self {
        let selection = TextSelectionHandle::new("", cx);
        let selection_id = selection.entity_id();
        let virtual_blocks = Rc::new(RefCell::new(VirtualBlockSelection::default()));
        let frame = Rc::new(RefCell::new(PaintedText::default()));

        let view_for_events = view.clone();
        let blocks_for_events = virtual_blocks.clone();
        selection
            .subscribe(
                move |event, cx| match event {
                    TextSelectionEvent::SelectionChanged(snapshot) => {
                        let snapshot = *snapshot;
                        let _ = view_for_events.update(cx, |state, cx| {
                            let changed = blocks_for_events
                                .borrow_mut()
                                .update(snapshot, selection_id);
                            if snapshot.is_none() || changed {
                                state.preserve_inline_selection = false;
                            }
                            let was_selecting = state.is_selecting;
                            state.is_selecting =
                                snapshot.is_some_and(|snapshot| snapshot.is_selecting());
                            if state.is_selecting {
                                state.end_multi_click_selection(cx);
                            }
                            // Report a drag once it ends, and a clear.
                            if (was_selecting && !state.is_selecting) || snapshot.is_none() {
                                state.mark_selection_for_report();
                            }
                            cx.notify();
                        });
                    }
                    TextSelectionEvent::AutoScroll(delta) => {
                        let delta = *delta;
                        let _ = view_for_events.update(cx, |state, cx| {
                            if state.scrollable {
                                state.set_auto_scroll(delta, cx);
                            } else if delta.is_none() {
                                state.stop_auto_scroll();
                            }
                        });
                    }
                    TextSelectionEvent::Cleared => {}
                    TextSelectionEvent::TouchSelectionChanged => {
                        let _ = view_for_events.update(cx, |_, cx| cx.notify());
                    }
                },
                cx,
            )
            .detach();

        let view_for_clear = view.clone();
        let blocks_for_clear = virtual_blocks.clone();
        selection.clear_with(
            move |cx| {
                blocks_for_clear.replace(VirtualBlockSelection::default());
                let _ = view_for_clear.update(cx, |state, cx| {
                    state.reset_selection();
                    cx.notify();
                });
            },
            cx,
        );

        let view_for_copy = view.clone();
        selection.copy_with(
            move |cx| {
                let Some(view) = view_for_copy.upgrade() else {
                    return String::new();
                };
                let state = view.read(cx);
                // Use the same block bounds and projection refresh for selection reports and copy.
                state.selection_adapter.selected_text(state, cx)
            },
            cx,
        );

        let view_for_owner = view.clone();
        let view_for_text = view.clone();
        selection.set_content(
            move |_| Some(view_for_owner.upgrade()?.into_any()),
            move |cx| {
                view_for_text
                    .upgrade()
                    .map(|view| view.read(cx).source())
                    .unwrap_or_default()
            },
            cx,
        );

        let view_for_content_key = view.clone();
        selection.resolve_content_key_with(
            move |point, cx| {
                let view = view_for_content_key.upgrade()?;
                view.read(cx)
                    .block_ix_at(point.y)
                    .map(|block| TextSelectionContentKey::new(block as u64))
            },
            cx,
        );

        selection.focus_with(
            move |window, cx| {
                let Some(view) = view.upgrade() else {
                    return;
                };
                let focus_handle = view.read(cx).focus_handle.clone();
                view.update(cx, |state, _| state.is_selecting = true);
                focus_handle.focus(window, cx);
            },
            cx,
        );

        Self {
            selection,
            virtual_blocks,
            frame,
            layout_revision: None,
        }
    }

    pub(super) fn update_layout_revision(&mut self, revision: usize, is_selecting: bool) -> bool {
        let changed = self
            .layout_revision
            .is_some_and(|previous| previous != revision);
        if !changed || !is_selecting {
            self.layout_revision = Some(revision);
        }
        changed && !is_selecting
    }

    pub(super) fn clear_copy_projections(&self, cx: &App) {
        self.selection.clear_table_cell_selection(cx);
        self.frame.borrow_mut().copy_projections.clear();
        self.frame.borrow_mut().scrolled_out.clear();
    }

    /// Registers `projection` as it paints, with the table cell it is in.
    pub(super) fn register_copy_projection(&self, projection: CopyProjection, cx: &App) {
        let cell = GlobalState::global(cx).table_cell();
        self.frame
            .borrow_mut()
            .copy_projections
            .push((projection, cell));
    }

    /// Keeps the blocks that the selection starts and ends in when they have
    /// scrolled out of view. Call it before [`Self::begin_frame`] forgets what
    /// the last frame painted.
    pub(super) fn keep_scrolled_out_ends(&self, state: &TextViewState, cx: &App) {
        if !state.scrollable {
            return;
        }
        let frame = &mut *self.frame.borrow_mut();
        if state.has_view_selection() {
            // This one has no ends in the text.
            frame.scrolled_out.clear();
            return;
        }
        if frame.scrolled_out_revision != state.committed_revision() {
            frame.scrolled_out_revision = state.committed_revision();
            let blocks = &state.parsed_content.document.blocks;
            frame.scrolled_out.retain(|kept| kept.is_current(blocks));
        }
        self.update_scrolled_out_ends(frame, state, cx);
        // A selection kept through a reflow stays as it is: its ends are not
        // where they were in the new layout.
        if state.preserve_inline_selection {
            return;
        }
        for block in &mut frame.scrolled_out {
            let ends = self.ends_in(block, cx);
            if block.ends != ends {
                block.ends = ends;
                if let Some(ends) = ends {
                    let anchor_cell = self.selection.table_cell_selection(cx);
                    project_all(&block.projections, ends, anchor_cell);
                }
            }
        }
    }

    fn update_scrolled_out_ends(&self, frame: &mut PaintedText, state: &TextViewState, cx: &App) {
        let [anchor, cursor] = self
            .selection
            .content_keys(cx)
            .map(|key| key.map(|key| key.value() as usize));
        // The cursor of a drag stays with the pointer, not with its block.
        let ends = [anchor, cursor.filter(|_| !state.is_selecting)];
        frame
            .scrolled_out
            .retain(|kept| ends.contains(&Some(kept.ix)) && !state.is_block_in_view(kept.ix));
        for ix in ends.into_iter().flatten() {
            if frame.scrolled_out.iter().any(|kept| kept.ix == ix) || state.is_block_in_view(ix) {
                continue;
            }
            let Some(block) = state.parsed_content.document.blocks.get(ix) else {
                continue;
            };
            let states = block.states();
            let projections = frame
                .copy_projections
                .extract_if(.., |(projection, _)| {
                    projection.key().is_some_and(|key| states.contains(&key))
                })
                .collect();
            frame.scrolled_out.push(ScrolledOutBlock {
                ix,
                content_origin: frame.content_origin,
                projections,
                ends: None,
            });
        }
    }

    /// The anchor and the cursor in the window as of when `block` painted. All
    /// places above the block are the same, and all below it, as they select
    /// the same of it. They are told by their block or view, not by where they
    /// are: the content may have been laid out anew since.
    fn ends_in(
        &self,
        block: &ScrolledOutBlock,
        cx: &App,
    ) -> Option<(Point<Pixels>, Point<Pixels>)> {
        /// Further than any block is tall, and still exact to a pixel.
        const FAR: Pixels = gpui::px(8_000_000.);

        let snapshot = self.selection.snapshot(cx)?;
        let id = self.selection.entity_id();
        let (anchor, cursor) = (snapshot.anchor(), snapshot.cursor());
        if ![anchor, cursor]
            .map(|end| end.entity_id())
            .contains(&Some(id))
        {
            return None;
        }
        let place = |end: TextSelectionEndpoint| {
            let above = if end.entity_id() != Some(id) {
                snapshot.coverage() == TextSelectionCoverage::FromStart
            } else {
                match end.content_key() {
                    Some(key) if key.value() as usize != block.ix => {
                        (key.value() as usize) < block.ix
                    }
                    _ => return block.content_origin + end.content_point(),
                }
            };
            gpui::point(Pixels::ZERO, if above { -FAR } else { FAR })
        };
        Some((place(anchor), place(cursor)))
    }

    /// Starts recording what the view paints, and what hit testing reads
    /// when `hit_test` is given.
    pub(super) fn begin_frame(&self, hit_test: Option<PaintedHitTest>) {
        let mut frame = self.frame.borrow_mut();
        frame.selection.take();
        frame.text_bounds.clear();
        frame.text_runs.clear();
        frame.copy_projections.clear();
        frame.selection_edges = None;
        frame.hit_test = hit_test;
    }

    /// Whether this frame records what hit testing reads.
    pub(super) fn records_hit_test(&self) -> bool {
        self.frame.borrow().hit_test.is_some()
    }

    /// Records an image painted at `bounds` from `source`, when this frame
    /// records what hit testing reads.
    pub(super) fn register_image(&self, bounds: Bounds<Pixels>, source: Range<usize>) {
        if let Some(hit_test) = &mut self.frame.borrow_mut().hit_test {
            hit_test.images.push((bounds, source));
        }
    }

    /// Runs `f` on the last frame painted, as long as it recorded what hit
    /// testing reads, painted the document of `revision`, and its view is
    /// still in the window.
    pub(super) fn with_hit_test_frame<R>(
        &self,
        revision: usize,
        f: impl FnOnce(&PaintedText, &PaintedHitTest) -> Option<R>,
    ) -> Option<R> {
        let frame = self.frame.borrow();
        let hit_test = frame.hit_test.as_ref()?;
        if hit_test.revision != revision || hit_test.painted.upgrade().is_none() {
            return None;
        }
        f(&frame, hit_test)
    }

    /// Records one inline's painted selection ends. Inlines paint in document
    /// order, so the first start and the last end are the view's.
    pub(super) fn register_selection_edges(&self, start: Bounds<Pixels>, end: Bounds<Pixels>) {
        let mut frame = self.frame.borrow_mut();
        let first = frame.selection_edges.map_or(start, |(first, _)| first);
        frame.selection_edges = Some((first, end));
    }

    pub(super) fn register_text_run(&self, run: TextSelectionRun) {
        self.frame.borrow_mut().text_runs.push(run);
    }

    pub(super) fn register_inline(&self, bounds: Vec<Bounds<Pixels>>) {
        self.frame.borrow_mut().text_bounds.extend(bounds);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn register(
        &self,
        hitbox: Hitbox,
        bounds: Bounds<Pixels>,
        scroll_offset: Point<Pixels>,
        self_scroll: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.frame.borrow_mut().content_origin = bounds.origin + scroll_offset;
        let frame = self.frame.borrow();
        self.selection.set_hit_test_runs(&frame.text_runs, cx);
        let registration = TextSelectionRegistration::new(hitbox, bounds)
            .with_scroll_offset(scroll_offset)
            .in_paint_order()
            .with_text_bounds(frame.text_bounds.clone())
            .with_self_scroll(self_scroll)
            .with_rendered_element(&self.selection, window, cx);
        let registration = match frame.selection_edges {
            Some((start, end)) => registration.with_selection_edges(start, end),
            None => registration,
        };
        drop(frame);
        self.selection.register(registration, window, cx);
    }

    /// Lays out the touch handles this view owns; see
    /// [`TextSelectionHandle::prepaint_touch_handles`].
    pub(super) fn prepaint_touch_handles(
        &self,
        window: &mut Window,
        cx: &App,
    ) -> crate::TouchHandleLayout {
        self.selection.prepaint_touch_handles(window, cx)
    }

    /// Paints the touch handles this view owns, after its content for the
    /// frame; see [`TextSelectionHandle::paint_touch_handles`].
    pub(super) fn paint_touch_handles(
        &self,
        layout: &crate::TouchHandleLayout,
        color: gpui::Hsla,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.selection
            .paint_touch_handles(layout, color, window, cx);
    }

    pub(super) fn record_table_cell(&self, bounds: Bounds<Pixels>, cx: &App) {
        self.selection.record_table_cell(bounds, cx);
    }

    pub(super) fn painted_selection_points(
        &self,
        cx: &App,
    ) -> Option<(Point<Pixels>, Point<Pixels>)> {
        let frame = self.frame.borrow();
        let selection = frame.selection.get_or_init(|| {
            let (anchor, cursor) = self.selection_points(cx)?;
            Some(PaintedSelection {
                anchor,
                cursor,
                anchor_cell: self.selection.table_cell_selection(cx),
            })
        });
        let &PaintedSelection {
            anchor,
            cursor,
            anchor_cell,
        } = selection.as_ref()?;
        crate::global_state::confine_to_cell(
            anchor_cell.map(|bounds| (anchor, bounds)),
            GlobalState::global(cx).table_cell(),
            anchor,
            cursor,
        )
    }

    pub(super) fn selection_points(&self, cx: &App) -> Option<(Point<Pixels>, Point<Pixels>)> {
        let points = self.selection.snapshot(cx)?.window_points()?;
        Some((points.anchor(), points.cursor()))
    }

    // The text this view contributes to a copy or selection report.
    pub(super) fn selected_text(&self, state: &TextViewState, cx: &App) -> String {
        if !state.has_current_copy_document() {
            return String::new();
        }
        let selection_id = self.selection.entity_id();
        // Read the handle itself: event subscribers may not have run
        // yet when input and Copy arrive in the same App update.
        let mut current = VirtualBlockSelection::default();
        current.update(self.selection.snapshot(cx), selection_id);
        let previous = self.virtual_blocks.borrow();
        let range_changed = current.anchor != previous.anchor
            || current.cursor != previous.cursor
            || current.coverage != previous.coverage;
        drop(previous);
        let anchor_cell = self.selection.table_cell_selection(cx);
        // Gesture snapshots are current before paint. Refresh the rich
        // document's byte ranges from its retained native layouts
        // before its existing Plain/Source serializer reads them.
        if !state.has_view_selection() && (!state.preserve_inline_selection || range_changed) {
            if let Some(points) = state.selection_points(cx) {
                // Only represented source states are refreshed.
                // Offscreen AST selections retain their logical ends.
                let frame = self.frame.borrow();
                for block in &frame.scrolled_out {
                    if let Some(ends) = self.ends_in(block, cx) {
                        project_all(&block.projections, ends, anchor_cell);
                    }
                }
                project_all(&frame.copy_projections, points, anchor_cell);
            }
        }
        let last = state.parsed_content.document.blocks.len().saturating_sub(1);
        let blocks = if anchor_cell.is_some() {
            let Some(anchor) = current
                .anchor
                .filter(|anchor| anchor.endpoint.entity_id() == Some(selection_id))
            else {
                return String::new();
            };
            anchor.block_ix.map(|ix| ix..=ix)
        } else {
            current.block_range(selection_id, last)
        };
        let empty_ends = blocks.as_ref().map_or([false; 2], |blocks| {
            [*blocks.start(), *blocks.end()].map(|ix| {
                [current.anchor, current.cursor]
                    .iter()
                    .any(|end| end.is_some_and(|end| end.block_ix == Some(ix)))
                    && self.selects_nothing_of(ix, state)
            })
        });
        state.selected_text_in(blocks, empty_ends)
    }

    /// Whether the block at `ix` has painted text, or an object, and the
    /// selection takes none of it. A block that never painted reports no
    /// selection either, and nothing is known of it.
    fn selects_nothing_of(&self, ix: usize, state: &TextViewState) -> bool {
        let blocks = &state.parsed_content.document.blocks;
        let Some(block) = blocks.get(ix).filter(|block| !block.has_selection()) else {
            return false;
        };
        let frame = self.frame.borrow();
        if let Some(kept) = frame.scrolled_out.iter().find(|kept| kept.ix == ix) {
            return !kept.projections.is_empty() && kept.is_current(blocks);
        }
        let states = block.states();
        frame
            .copy_projections
            .iter()
            .filter_map(|(projection, _)| projection.key())
            .any(|key| states.contains(&key))
    }

    pub(super) fn set_local_selection(&self, active: bool, cx: &mut App) {
        self.selection.set_local_selection(active, cx);
    }

    /// See [`TextSelectionHandle::hold_multi_click`].
    pub(super) fn hold_multi_click(
        &self,
        start: Bounds<Pixels>,
        end: Bounds<Pixels>,
        click_count: usize,
        cx: &mut App,
    ) {
        self.selection.hold_multi_click(start, end, click_count, cx);
    }

    pub(super) fn is_part_of_window_selection(&self, cx: &App) -> bool {
        let id = self.selection.entity_id();
        self.selection.snapshot(cx).is_some_and(|snapshot| {
            snapshot.anchor().entity_id() == Some(id) || snapshot.cursor().entity_id() == Some(id)
        })
    }

    pub(super) fn has_selection_snapshot(&self, cx: &App) -> bool {
        self.selection.snapshot(cx).is_some()
    }

    #[cfg(test)]
    pub(super) fn text_run_count(&self) -> usize {
        self.frame.borrow().text_runs.len()
    }

    #[cfg(test)]
    pub(super) fn text_bounds(&self) -> Vec<Bounds<Pixels>> {
        self.frame.borrow().text_bounds.clone()
    }

    /// Just inside the character at `index` of the text run painted this
    /// frame with `text`, in the middle of its row.
    #[cfg(test)]
    pub(super) fn text_position(&self, text: &str, index: usize) -> Point<Pixels> {
        let frame = self.frame.borrow();
        let layout = frame
            .text_runs
            .iter()
            .find(|run| run.text().as_ref() == text)
            .unwrap()
            .layout();
        layout.position_for_index(index).unwrap()
            + gpui::point(gpui::px(1.), layout.line_height() / 2.)
    }

    #[cfg(test)]
    pub(super) fn first_text_position(&self, index: usize) -> Point<Pixels> {
        let frame = self.frame.borrow();
        let layout = frame.text_runs.first().unwrap().layout();
        layout.position_for_index(index).unwrap()
            + gpui::point(Pixels::ZERO, layout.line_height() / 2.)
    }
}
