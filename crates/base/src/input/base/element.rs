use crate::input::{
    DiagnosticColors, DiagnosticEntry, DiagnosticSeverity, DiagnosticTag, DisplayMap,
    EditorLineNumberRenderer, FoldRange, InputExtras as _, InputModeKind, OverviewRulerLane,
};
use gpui::Corners;
use gpui::Half;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AvailableSpace, BorderStyle, Bounds, ContentMask, Edges, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId,
};
use gpui::{
    HighlightStyle, Hitbox, HitboxBehavior, Hsla, InteractiveElement, IntoElement, LayoutId,
    LongPressEvent, MouseButton, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement as _, Path,
    Pixels, Point, Position, ShapedLine, SharedString, Size, StrikethroughStyle, Style,
    Styled as _, TextAlign, TextRun, TextStyle, TouchDragEvent, TouchPhase, TruncateFrom,
    UnderlineStyle, Window, fill, outline, point, px, relative, size,
};
use ropey::Rope;
use smallvec::SmallVec;
use std::{collections::BTreeSet, ops::Range, rc::Rc, time::Duration};
use web_time::Instant;

use crate::{
    Scrollbar, ScrollbarPlacement, Side,
    input::{
        RopeExt as _,
        blink_cursor::CURSOR_WIDTH,
        display_map::{FontSpan, InputLine, LineLayout, WINDOWED_LINE_MIN_BYTES},
        long_lines::window_columns,
    },
};

use super::{
    GutterColumn, InputBaseState, PrepaintCaretGeometry, RangeDecorationStyle, TextDecoration,
    layout::{LastLayout, WhitespaceIndicators},
    mode::LayoutMode,
    tab_stops::{expand_tabs, expanded_width, tab_stop_width},
};

#[cfg(test)]
#[path = "diagnostic_tests.rs"]
mod diagnostic_tests;

const UNNECESSARY_DIAGNOSTIC_FADE_OUT: f32 = 0.5;

fn diagnostic_highlight_style(
    severity: DiagnosticSeverity,
    tags: &[DiagnosticTag],
    colors: DiagnosticColors,
) -> HighlightStyle {
    let unnecessary = tags.contains(&DiagnosticTag::UNNECESSARY);
    let deprecated = tags.contains(&DiagnosticTag::DEPRECATED);
    let tagged_hint = severity == DiagnosticSeverity::Hint && (unnecessary || deprecated);
    let color = match severity {
        DiagnosticSeverity::Error => colors.error,
        DiagnosticSeverity::Warning => colors.warning,
        DiagnosticSeverity::Info => colors.info,
        DiagnosticSeverity::Hint => colors.hint,
    };
    HighlightStyle {
        underline: (!tagged_hint).then_some(UnderlineStyle {
            color: Some(color),
            thickness: px(1.),
            wavy: true,
        }),
        strikethrough: deprecated.then_some(StrikethroughStyle {
            thickness: px(1.),
            color: None,
        }),
        fade_out: unnecessary.then_some(UNNECESSARY_DIAGNOSTIC_FADE_OUT),
        ..Default::default()
    }
}

fn diagnostic_highlights<'a>(
    diagnostics: impl Iterator<Item = &'a DiagnosticEntry>,
    colors: DiagnosticColors,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut faded_count = 0;
    let mut styles = diagnostics
        .map(|entry| {
            let style = diagnostic_highlight_style(
                entry.severity,
                entry.tags.as_deref().unwrap_or_default(),
                colors,
            );
            faded_count += usize::from(style.fade_out.is_some());
            (entry.range.clone(), style)
        })
        .collect::<Vec<_>>();

    if faded_count > 1 {
        // GPUI combines fade factors cumulatively. Merge diagnostic ranges first
        // so overlapping Unnecessary tags fade each byte only once.
        styles = combine_highlights([], styles);
        for (_, style) in &mut styles {
            if style.fade_out.is_some() {
                style.fade_out = Some(UNNECESSARY_DIAGNOSTIC_FADE_OUT);
            }
        }
    }

    styles
}

const BOTTOM_MARGIN_ROWS: usize = 3;
pub(super) const RIGHT_MARGIN: Pixels = px(10.);
pub(super) const LINE_NUMBER_RIGHT_MARGIN: Pixels = px(6.);
const FOLD_ICON_WIDTH: Pixels = px(14.);
const FOLD_ICON_HITBOX_WIDTH: Pixels = px(18.);
/// The side of a line decoration's gutter icon, as a fraction of the line height.
const GUTTER_ICON_SIZE: f32 = 0.6;
/// Space between a gutter icon and the line numbers, as a fraction of the line height.
const GUTTER_ICON_GAP: f32 = 0.2;
/// Space between the gutter decoration strip and the line numbers.
const GUTTER_DECORATION_GAP: Pixels = px(4.);
/// Height of the pill an empty gutter decoration paints on a line boundary.
const GUTTER_BOUNDARY_MARK_HEIGHT: Pixels = px(8.);
const MIN_OVERVIEW_RULER_MARK_HEIGHT: Pixels = px(6.);
const MAX_HIGHLIGHT_LINE_LENGTH: usize = 10_000;
const MIN_LINE_NUMBER_DIGITS: usize = 3;
const MAX_LINE_NUMBER_DIGITS: usize = 9;
const MAX_DISPLAYED_LINE_NUMBER: usize = 999_999_999;

pub(super) fn line_number_len(total_lines: usize) -> usize {
    (total_lines.max(1).ilog10() as usize + 1).clamp(MIN_LINE_NUMBER_DIGITS, MAX_LINE_NUMBER_DIGITS)
}

/// Width of `digits` line-number digits, the part of the gutter that follows the line count.
pub(super) fn line_number_digits_width(
    digits: usize,
    font: gpui::Font,
    font_size: Pixels,
    window: &mut Window,
) -> Pixels {
    window
        .text_system()
        .shape_line(
            "+".repeat(digits).into(),
            font_size,
            &[TextRun {
                len: digits,
                font,
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        )
        .width
}

fn displayed_line_number(number: usize) -> usize {
    number.min(MAX_DISPLAYED_LINE_NUMBER)
}

const FOLD_CHEVRON_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m9 18 6-6-6-6"/></svg>"#;
const FOLD_CHEVRON_DOWN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"#;

/// Combine highlight lists into ordered, non-overlapping runs.
///
/// This is the same endpoint sweep as [`gpui::combine_highlights`], but it
/// applies the active styles in input order. GPUI folds the active highlight
/// ids from a `HashSet`, so when two styles set the same property the winner
/// depends on hash iteration order: it changes with the ids of the styles in
/// the visible range and can even differ between identical compositions. Here
/// a later style always wins, which is the order the editor's decoration
/// layers document.
fn combine_highlights(
    base: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    overrides: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let highlights: Vec<(Range<usize>, HighlightStyle)> = base
        .into_iter()
        .chain(overrides)
        .filter(|(range, _)| !range.is_empty())
        .collect::<Vec<_>>();

    let mut endpoints = Vec::with_capacity(highlights.len() * 2);
    for (ix, (range, _)) in highlights.iter().enumerate() {
        endpoints.push((range.start, ix, true));
        endpoints.push((range.end, ix, false));
    }
    endpoints.sort_unstable_by_key(|(position, _, _)| *position);

    let mut combined = Vec::with_capacity(highlights.len());
    let mut active: BTreeSet<usize> = BTreeSet::new();
    let mut position = 0;
    for (endpoint, id, is_start) in endpoints {
        if endpoint > position && !active.is_empty() {
            let style = active.iter().fold(HighlightStyle::default(), |style, id| {
                style.highlight(highlights[*id].1)
            });
            combined.push((position..endpoint, style));
        }
        position = endpoint;
        if is_start {
            active.insert(id);
        } else {
            active.remove(&id);
        }
    }
    combined
}

fn compose_decorations(
    mut styles: Vec<(Range<usize>, HighlightStyle)>,
    decorations: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    visible_byte_range: Range<usize>,
) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
    let mut visible_decorations = decorations
        .into_iter()
        .filter_map(|(range, style)| {
            let range =
                range.start.max(visible_byte_range.start)..range.end.min(visible_byte_range.end);
            (!range.is_empty()).then_some((range, style))
        })
        .peekable();

    if visible_decorations.peek().is_none() {
        return (!styles.is_empty()).then_some(styles);
    }
    if styles.is_empty() {
        styles.push((visible_byte_range.clone(), HighlightStyle::default()));
    }

    // Decorations are application-authored overrides and must win over syntax
    // and semantic highlighting when both set the same style property.
    Some(combine_highlights(styles, visible_decorations))
}

fn compose_decoration_collections<'a>(
    mut styles: Vec<(Range<usize>, HighlightStyle)>,
    collections: impl IntoIterator<Item = &'a [TextDecoration]>,
    visible_byte_range: Range<usize>,
) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
    // Apply collections in reverse creation order so the first collection is
    // composed last and retains its documented precedence.
    let collections = collections.into_iter().collect::<Vec<_>>();
    for decorations in collections.into_iter().rev() {
        styles = compose_decorations(
            styles,
            decorations
                .iter()
                .map(|decoration| (decoration.range.clone(), decoration.style)),
            visible_byte_range.clone(),
        )
        .unwrap_or_default();
    }

    (!styles.is_empty()).then_some(styles)
}

/// How long a frame may spend wrapping after a wrap width or font change. The lines on screen are
/// wrapped even past it, and the lines off screen one at least.
const WRAP_BUDGET: Duration = Duration::from_millis(4);

#[cfg(test)]
thread_local! {
    /// Replaces [`WRAP_BUDGET`] in tests; zero wraps one line off screen per frame.
    static TEST_WRAP_BUDGET: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    /// How many rows [`TextElement::layout_ranges_corners`] went over.
    static WALKED_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many lines [`InputState::wrap_for_frame`] went over to find those on screen.
    static WALKED_LINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn wrap_budget() -> Duration {
    #[cfg(test)]
    if let Some(budget) = TEST_WRAP_BUDGET.with(|budget| budget.get()) {
        return budget;
    }
    WRAP_BUDGET
}

/// The text at the top of the viewport, to keep it there while rows above change.
#[derive(Clone, Copy, Debug)]
struct ScrollAnchor {
    /// Buffer line and byte offset where the first visible row starts.
    line: usize,
    offset: usize,
    /// How far the viewport is scrolled past the top of that row.
    past_row_top: f64,
}

impl<M: InputModeKind> InputBaseState<M> {
    /// The text at the top of the viewport, or `None` while an explicit scroll waits to be
    /// applied: that scroll decides where the viewport goes.
    fn scroll_anchor(&self, line_height: Pixels) -> Option<ScrollAnchor> {
        if self.deferred_scroll_offset.is_some() || self.deferred_scroll_y_f64.is_some() {
            return None;
        }
        let row_count = self.display_map.display_row_count();
        if row_count == 0 {
            return None;
        }
        let line_height = f64::from(f32::from(line_height));
        let scroll_top = (-self.effective_scroll_y_f64()).max(0.);
        let row = ((scroll_top / line_height).floor() as usize).min(row_count - 1);
        let point = self
            .display_map
            .display_pos_to_buffer_pos(crate::input::DisplayPoint::new(row, 0));
        Some(ScrollAnchor {
            line: point.line,
            offset: self.text.line_start_offset(point.line) + point.col,
            past_row_top: scroll_top - row as f64 * line_height,
        })
    }

    /// Scroll so that `anchor`'s text is at the top of the viewport again.
    fn restore_scroll_anchor(&mut self, anchor: ScrollAnchor, line_height: Pixels) {
        let line_height = f64::from(f32::from(line_height));
        let row = self.display_map.offset_to_display_row(anchor.offset, false);
        let y = -(row as f64 * line_height + anchor.past_row_top);
        let delta = y - self.effective_scroll_y_f64();
        if delta.abs() <= f64::EPSILON {
            return;
        }
        let handle_y = px(y as f32);
        self.scroll_y_f64 = y;
        self.last_synced_handle_y.set(handle_y);
        let x = self.scroll_handle.offset().x;
        self.scroll_handle.set_offset(point(x, handle_y));
        // The text didn't move, so a resize that owned the scroll still owns it.
        if let Some(geometry) = self.prepaint_caret_geometry.as_mut() {
            geometry.scroll_y_f64 += delta;
        }
    }

    /// Wrap the text at `wrap_width` for this frame. The lines on screen are wrapped at once,
    /// the others while what they left of [`WRAP_BUDGET`] lasts: first a screen below and
    /// above, then the rest.
    /// Lines not wrapped yet keep their old rows, and the text at the top of the viewport
    /// stays there while rows above it change.
    ///
    /// An auto grow field wraps every line at once: its height depends on their rows.
    fn wrap_for_frame(
        &mut self,
        wrap_width: Option<Pixels>,
        width_changed: bool,
        line_height: Pixels,
        viewport_height: Pixels,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.mode.is_auto_grow() || self.is_single_line() {
            if width_changed || self.display_map.wrap_width() != wrap_width {
                self.display_map.on_layout_changed(wrap_width, cx);
            }
            self.mode.update_auto_grow(&self.display_map);
            return;
        }
        if !width_changed && !self.display_map.has_stale_lines() {
            return;
        }

        // The budget counts the lines on screen too, so that a frame's wrapping stays near it.
        let deadline = Instant::now() + wrap_budget();
        // The scroll offset was set for the last frame's line height, which a new font size
        // changes: find the anchor with that height, then scale how far it is into its row.
        // A font size of 0 leaves no height to scale from.
        let last_line_height = self
            .last_layout
            .as_ref()
            .map(|layout| layout.line_height)
            .filter(|&height| height > px(0.))
            .unwrap_or(line_height);
        let anchor = self
            .scroll_anchor(last_line_height)
            .map(|anchor| ScrollAnchor {
                past_row_top: anchor.past_row_top * f64::from(line_height / last_line_height),
                ..anchor
            });
        if width_changed {
            self.display_map.begin_wrap_width(wrap_width, cx);
        }
        if self.display_map.has_stale_lines() {
            let line_count = self.display_map.buffer_line_count();
            let first = anchor.map_or(0, |anchor| anchor.line);
            // The anchor's line may start above the viewport.
            let rows_above = anchor.map_or(0, |anchor| {
                self.display_map
                    .offset_to_display_row(anchor.offset, false)
                    .saturating_sub(self.display_map.buffer_line_to_display_row(anchor.line))
            });
            // Rows without a height would fit in any number.
            let screen_rows = if line_height > px(0.) {
                viewport_visible_lines(viewport_height, line_height) + 1
            } else {
                1
            };
            let mut rows = 0;
            let mut end = first;
            while end < line_count && rows < rows_above + screen_rows {
                #[cfg(test)]
                WALKED_LINES.with(|walked| walked.set(walked.get() + 1));
                self.display_map.wrap_stale_lines(end..end + 1, None, cx);
                rows += self.display_map.visible_wrap_row_count_for_buffer_line(end);
                // Lines hidden by a fold aren't on screen: they wait like the others.
                end = self.display_map.next_visible_line(end);
            }

            let margin = (end - first).max(1);
            for lines in [
                end..(end + margin).min(line_count),
                first.saturating_sub(margin)..first,
                first..line_count,
                0..first,
            ] {
                // A range cut short by the deadline ends the frame's wrapping; a range done
                // gives way to the next. Every frame wraps a line at least.
                let end = lines.end;
                if self.display_map.wrap_stale_lines(lines, Some(deadline), cx) < end {
                    break;
                }
            }
            if self.display_map.has_stale_lines() {
                window.request_animation_frame();
            }
        }
        if let Some(anchor) = anchor {
            self.restore_scroll_anchor(anchor, line_height);
        }
    }

    /// Give soft wrap the ranges that decorations draw in another weight or style than the
    /// font, so that a bold run wraps where it is drawn instead of running past the edge.
    /// Worked out again only when the text or the decorations changed.
    pub(super) fn sync_font_spans(&mut self, cx: &mut gpui::Context<Self>) {
        let key = (
            self.document_revision,
            self.extras.decorations_revision(),
            self.masked,
        );
        if self.font_spans_key == Some(key) {
            return;
        }
        self.font_spans_key = Some(key);
        let changes_font =
            |d: &&TextDecoration| d.style.font_weight.is_some() || d.style.font_style.is_some();
        // A masked input draws no decorations.
        let layers: Vec<Vec<TextDecoration>> = if self.masked {
            Vec::new()
        } else {
            self.extras
                .decoration_layers()
                .into_iter()
                .map(|layer| layer.iter().filter(changes_font).cloned().collect())
                .collect()
        };
        let mut spans: Vec<FontSpan> = Vec::new();
        if layers.iter().any(|layer| !layer.is_empty()) {
            let styles = compose_decoration_collections(
                Vec::new(),
                layers.iter().map(Vec::as_slice),
                0..self.text.len(),
            );
            for (range, style) in styles.unwrap_or_default() {
                let (weight, font_style) = (style.font_weight, style.font_style);
                if weight.is_none() && font_style.is_none() {
                    continue;
                }
                match spans.last_mut() {
                    Some(last)
                        if last.range.end == range.start
                            && last.weight == weight
                            && last.style == font_style =>
                    {
                        last.range.end = range.end;
                    }
                    _ => spans.push(FontSpan {
                        range,
                        weight,
                        style: font_style,
                    }),
                }
            }
        }
        let rows = self.display_map.wrap_row_count();
        self.display_map.set_font_spans(spans.into(), cx);
        // This frame's height was set from the rows before; an auto-growing field takes the
        // new count on the next.
        if self.mode.is_auto_grow() && self.display_map.wrap_row_count() != rows {
            self.mode.update_auto_grow(&self.display_map);
            cx.notify();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct EditorScrollbarLayout {
    bounds: Bounds<Pixels>,
    scroll_size: Size<Pixels>,
    // Excludes editor padding from scroll range while the track still includes it.
    scroll_viewport_size: Size<Pixels>,
    gutter_gap: Pixels,
}

/// What the unwrapped width of the longest line depends on. While it holds,
/// prepaint reuses the stored width instead of copying the line and asking
/// the text system for it again on every frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LongestLineKey {
    document_revision: u64,
    row: usize,
    len: usize,
    font: gpui::Font,
    text_size: Pixels,
    wrap_width: Option<Pixels>,
    tab_size: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EditorScrollbarSnapshot {
    layout: EditorScrollbarLayout,
    cursor_scroll_offset: Point<Pixels>,
    scroll_height_f64: f64,
    scroll_y_f64: f64,
    soft_wrap: bool,
    line_height: Pixels,
    padding_top: Pixels,
    wrap_width: Option<Pixels>,
    placement: ScrollbarPlacement,
    horizontal_bounds: Option<Bounds<Pixels>>,
}

impl EditorScrollbarSnapshot {
    pub(super) fn viewport(&self) -> Bounds<Pixels> {
        self.layout.bounds
    }

    fn new<M: InputModeKind>(
        input_bounds: Bounds<Pixels>,
        last_layout: &LastLayout,
        scroll_size: Size<Pixels>,
        scroll_height_f64: f64,
        cursor_scroll_offset: Point<Pixels>,
        scroll_y_f64: f64,
        state: &InputBaseState<M>,
    ) -> Self {
        let mut layout = EditorScrollbarLayout::new(
            input_bounds,
            last_layout.text_origin_x,
            scroll_size,
            state.editor_paddings,
            state.scrollbar_placement,
        );
        if state.gutter_side.is_left()
            && !state.scrollbar_placement.is_left()
            && last_layout.line_number_width > px(0.)
        {
            layout.set_gutter_gap(last_layout.gutter_gap);
        }
        let horizontal_bounds = (state.gutter_side.is_right()
            && state.scrollbar_placement.is_left()
            && last_layout.line_number_width > px(0.))
        .then(|| {
            let inset = (state.editor_paddings.right * 2. + last_layout.line_number_width
                - last_layout.gutter_gap)
                .max(px(0.));
            Bounds::new(
                layout.bounds.origin,
                size(
                    (layout.bounds.size.width - inset).max(px(0.)),
                    layout.bounds.size.height,
                ),
            )
        });
        Self {
            layout,
            horizontal_bounds,
            cursor_scroll_offset,
            scroll_height_f64,
            scroll_y_f64,
            soft_wrap: state.soft_wrap,
            line_height: last_layout.line_height,
            padding_top: state.editor_paddings.top,
            wrap_width: last_layout.wrap_width,
            placement: state.scrollbar_placement,
        }
    }
}

impl EditorScrollbarLayout {
    fn set_gutter_gap(&mut self, gap: Pixels) {
        // The track includes the gap but must exclude the number/folding lane.
        // Move its origin and both width measures together to keep scroll
        // limits consistent when an application changes that gap.
        let offset = self.gutter_gap - gap;
        self.bounds.origin.x += offset;
        self.bounds.size.width -= offset;
        self.scroll_size.width -= offset;
        self.scroll_viewport_size.width -= offset;
        self.gutter_gap = gap;
    }

    fn new(
        input_bounds: Bounds<Pixels>,
        text_origin_x: Pixels,
        scroll_size: Size<Pixels>,
        paddings: Edges<Pixels>,
        placement: ScrollbarPlacement,
    ) -> Self {
        let left = if placement.is_left() {
            -paddings.left
        } else if text_origin_x == px(0.) {
            px(0.)
        } else {
            paddings.left + text_origin_x - LINE_NUMBER_RIGHT_MARGIN
        };

        let bounds = Bounds::new(
            point(
                input_bounds.origin.x + left,
                input_bounds.origin.y - paddings.top,
            ),
            size(
                input_bounds.size.width - left + paddings.right,
                input_bounds.size.height + paddings.top + paddings.bottom,
            ),
        );

        Self {
            bounds,
            scroll_size: size(
                scroll_size.width - left + paddings.right + RIGHT_MARGIN,
                scroll_size.height,
            ),
            scroll_viewport_size: size(bounds.size.width, input_bounds.size.height),
            gutter_gap: LINE_NUMBER_RIGHT_MARGIN,
        }
    }
}

pub(super) struct EditorScrollbar<M: InputModeKind> {
    state: Entity<InputBaseState<M>>,
}

impl<M: InputModeKind> EditorScrollbar<M> {
    pub(super) fn new(state: Entity<InputBaseState<M>>) -> Self {
        Self { state }
    }
}

impl<M: InputModeKind> Element for EditorScrollbar<M> {
    type RequestLayoutState = ();
    type PrepaintState = (Vec<PaintQuad>, Option<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        Some("editor-scrollbar".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();

        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self.state.read(cx);
        let Some(snapshot) = state.editor_scrollbar_snapshot.get() else {
            return (Vec::new(), None);
        };
        // Marks follow the track the theme gives the scrollbar.
        let ruler = layout_overview_ruler(state, &snapshot, Scrollbar::themed_track_width(cx));
        let scroll_handle = state.scroll_handle.clone();

        if scroll_handle.offset() != snapshot.cursor_scroll_offset {
            scroll_handle.set_offset(snapshot.cursor_scroll_offset);
        }

        let renderer = state.scrollbar_renderer.clone();
        let padding_y_f64 = f64::from(f32::from(
            snapshot.layout.bounds.size.height - snapshot.layout.scroll_viewport_size.height,
        ));
        let presentation = super::EditorScrollbarContext {
            handle: scroll_handle,
            viewport: snapshot.layout.bounds,
            scroll_viewport: snapshot.layout.scroll_viewport_size,
            content: snapshot.layout.scroll_size,
            content_height_f64: snapshot.scroll_height_f64 + padding_y_f64,
            scroll_y_f64: snapshot.scroll_y_f64,
            axis: if snapshot.soft_wrap {
                crate::ScrollbarAxis::Vertical
            } else {
                crate::ScrollbarAxis::Both
            },
            placement: snapshot.placement,
        };
        let mut scrollbar = if let Some(renderer) = renderer {
            renderer(presentation, window, cx)
        } else {
            // The context rather than the bare handle, which reports no
            // viewport: the editor paints its own.
            if !snapshot.soft_wrap {
                Scrollbar::new(&presentation)
            } else {
                Scrollbar::vertical(&presentation)
            }
            .placement(snapshot.placement)
            .viewport_bounds(snapshot.layout.bounds)
            .when_some(snapshot.horizontal_bounds, |this, bounds| {
                this.horizontal_viewport_bounds(bounds)
            })
            .scroll_viewport_size(snapshot.layout.scroll_viewport_size)
            .scroll_size(snapshot.layout.scroll_size)
            .into_any_element()
        };

        scrollbar.prepaint_as_root(
            snapshot.layout.bounds.origin,
            snapshot.layout.bounds.size.into(),
            window,
            cx,
        );
        (ruler, Some(scrollbar))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Beneath the scrollbar, so its thumb passes over the marks and fades
        // without taking them along.
        for mark in std::mem::take(&mut prepaint.0) {
            window.paint_quad(mark);
        }
        if let Some(scrollbar) = prepaint.1.as_mut() {
            scrollbar.paint(window, cx);
        }
    }
}

// Prepaint and retained state must use the same range, including after content shrinks.
pub(super) fn clamp_horizontal_scroll_offset(
    offset: Pixels,
    scroll_width: Pixels,
    input_width: Pixels,
    text_align: TextAlign,
) -> Pixels {
    let caret_clearance = if text_align == TextAlign::Left {
        px(0.)
    } else {
        -CURSOR_WIDTH
    };
    let min_offset = (input_width - scroll_width + caret_clearance).min(caret_clearance);
    offset.clamp(min_offset, px(0.))
}

pub(super) fn clamp_vertical_scroll_offset_f64(
    scroll_top: f64,
    scroll_height: f64,
    input_height: f64,
) -> f64 {
    scroll_top.clamp((input_height - scroll_height).min(0.0), 0.0)
}

#[cfg(test)]
fn clamp_vertical_scroll_offset(
    scroll_top: Pixels,
    scroll_height: Pixels,
    input_height: Pixels,
) -> Pixels {
    px(clamp_vertical_scroll_offset_f64(
        f64::from(f32::from(scroll_top)),
        f64::from(f32::from(scroll_height)),
        f64::from(f32::from(input_height)),
    ) as f32)
}

/// Where the spacer rows that have a background are painted: their top
/// relative to the content origin, their height and their color. Rows from
/// `ghost_end` on are below the ghost lines and move down by their height.
fn place_spacer_backgrounds(
    layout: &LastLayout,
    rows: Vec<(Range<usize>, Hsla)>,
    ghost_end: Option<usize>,
) -> Vec<(Pixels, Pixels, Hsla)> {
    let ghost_height = layout.ghost_lines.map_or(px(0.), |(_, height)| height);
    rows.into_iter()
        .map(|(rows, color)| {
            let mut top = layout.display_row_y(rows.start);
            if ghost_end.is_some_and(|end| rows.start >= end) {
                top += ghost_height;
            }
            (top, layout.line_height * rows.len(), color)
        })
        .collect()
}

fn editor_gutter_bounds(
    input_bounds: Bounds<Pixels>,
    line_number_width: Pixels,
    ghost_lines_height: Pixels,
    paddings: Edges<Pixels>,
    side: Side,
) -> Bounds<Pixels> {
    let (x, outer_padding) = if side.is_left() {
        (input_bounds.origin.x - paddings.left, paddings.left)
    } else {
        (input_bounds.right() - line_number_width, paddings.right)
    };
    Bounds {
        origin: point(x, input_bounds.origin.y - paddings.top),
        size: size(
            line_number_width + outer_padding,
            input_bounds.size.height + ghost_lines_height + paddings.top + paddings.bottom,
        ),
    }
}

/// Return the part of `bounds` on the text's side of the gutter.
fn editor_text_bounds(
    bounds: Bounds<Pixels>,
    gutter_bounds: Bounds<Pixels>,
    side: Side,
) -> Bounds<Pixels> {
    let (left, right) = if side.is_left() {
        (gutter_bounds.right().max(bounds.left()), bounds.right())
    } else {
        (bounds.left(), gutter_bounds.left().min(bounds.right()))
    };
    Bounds::from_corners(
        point(left.min(right), bounds.top()),
        point(right, bounds.bottom()),
    )
}

/// Where a gutter or overview ruler decoration sits, in display rows.
#[derive(Clone, Debug, PartialEq)]
enum DecorationRows {
    /// The rows of every line the range touches. A range that starts inside a fold
    /// begins on the fold's row, which `folded_start` flags.
    Lines {
        rows: Range<usize>,
        folded_start: bool,
    },
    /// The boundary at the top of this row, for an empty range.
    Boundary(usize),
}

fn decoration_rows(text: &Rope, display_map: &DisplayMap, range: &Range<usize>) -> DecorationRows {
    let start_line = text.offset_to_point(range.start).row;
    let folded_start = display_map.is_buffer_line_hidden(start_line);
    let start = display_map.buffer_line_to_display_row(start_line);
    if range.is_empty() && !folded_start {
        let rows = display_map
            .buffer_line_to_display_row_range(start_line)
            .unwrap_or_default();
        // At a line's start the boundary is above it; anywhere else, such as the
        // end of a document without a final newline, below it.
        return DecorationRows::Boundary(if text.line_start_offset(start_line) == range.start {
            rows.start
        } else {
            rows.end
        });
    }
    let mut end_line = text.offset_to_point(range.end).row;
    // A half-open range ending at a line's start does not touch that line.
    if end_line > start_line && text.line_start_offset(end_line) == range.end {
        end_line -= 1;
    }
    let end = match display_map.buffer_line_to_display_row_range(end_line) {
        Some(rows) => rows.end,
        None => display_map.buffer_line_to_display_row(end_line) + 1,
    };
    DecorationRows::Lines {
        rows: start..end.max(start + 1),
        folded_start,
    }
}

/// The buffer bytes behind the visible rows, folded text included, so a query
/// finds every decoration that can paint in them. The end is the start of the
/// first line below the viewport, so it also takes a fold whose row is the last
/// one shown.
fn visible_buffer_span(
    text: &Rope,
    display_map: &DisplayMap,
    visible_range: &Range<usize>,
) -> Range<usize> {
    if visible_range.is_empty() {
        return 0..0;
    }
    let last_row = display_map.buffer_line_to_display_row(visible_range.end - 1);
    let end = if last_row + 1 < display_map.display_row_count() {
        text.line_start_offset(display_map.display_row_to_buffer_line(last_row + 1))
    } else {
        text.len()
    };
    text.line_start_offset(visible_range.start)..end
}

/// Overview ruler marks in display rows, sorted by lane and row. Painting keeps
/// them while the decorations, the text, the folds and the wrapping stay the same,
/// and only maps them onto the track each frame.
#[derive(Default)]
pub(super) struct OverviewRulerRows {
    key: Option<OverviewRulerKey>,
    rows: Vec<(OverviewRulerLane, Option<Hsla>, Range<usize>)>,
}

#[derive(PartialEq)]
struct OverviewRulerKey {
    decorations: u64,
    document: u64,
    /// The display map's rows version: rows move in place while a wrap width change is
    /// wrapped over frames, with the totals and the width unchanged.
    rows_version: usize,
    wrap_rows: usize,
    display_rows: usize,
    wrap_width: Option<Pixels>,
    folds: Vec<FoldRange>,
}

impl OverviewRulerKey {
    fn matches<M: InputModeKind>(
        &self,
        state: &InputBaseState<M>,
        snapshot: &EditorScrollbarSnapshot,
    ) -> bool {
        self.decorations == state.extras.overview_ruler_revision()
            && self.document == state.document_revision
            && self.rows_version == state.display_map.rows_version()
            && self.wrap_rows == state.display_map.wrap_row_count()
            && self.display_rows == state.display_map.display_row_count()
            && self.wrap_width == snapshot.wrap_width
            && self.folds.as_slice() == state.display_map.folded_ranges()
    }
}

fn lane_index(lane: OverviewRulerLane) -> u8 {
    match lane {
        OverviewRulerLane::Left => 0,
        OverviewRulerLane::Center => 1,
        OverviewRulerLane::Right => 2,
        OverviewRulerLane::Full => 3,
    }
}

/// Overview ruler marks on the vertical track, `track_width` wide, at the right of
/// the scrollbar's bounds.
fn layout_overview_ruler<M: InputModeKind>(
    state: &InputBaseState<M>,
    snapshot: &EditorScrollbarSnapshot,
    track_width: Pixels,
) -> Vec<PaintQuad> {
    let layout = &snapshot.layout;
    // The content height the thumb maps onto the track, padding included.
    let content_height_f64 = snapshot.scroll_height_f64
        + f64::from(f32::from(
            layout.bounds.size.height - layout.scroll_viewport_size.height,
        ));
    if content_height_f64 <= 0.0 {
        return Vec::new();
    }
    let mut cache = state.overview_ruler_rows.borrow_mut();
    if !cache
        .key
        .as_ref()
        .is_some_and(|key| key.matches(state, snapshot))
    {
        let mut rows: Vec<_> = state
            .extras
            .overview_ruler_decorations()
            .into_iter()
            .map(|decoration| {
                let rows =
                    match decoration_rows(&state.text, &state.display_map, decoration.range()) {
                        DecorationRows::Lines { rows, .. } => rows,
                        DecorationRows::Boundary(row) => row..row,
                    };
                (decoration.lane(), decoration.color(), rows)
            })
            .collect();
        rows.sort_by_key(|(lane, _, rows)| (lane_index(*lane), rows.start));
        *cache = OverviewRulerRows {
            key: Some(OverviewRulerKey {
                decorations: state.extras.overview_ruler_revision(),
                document: state.document_revision,
                rows_version: state.display_map.rows_version(),
                wrap_rows: state.display_map.wrap_row_count(),
                display_rows: state.display_map.display_row_count(),
                wrap_width: snapshot.wrap_width,
                folds: state.display_map.folded_ranges().to_vec(),
            }),
            rows,
        };
    }
    if cache.rows.is_empty() {
        return Vec::new();
    }

    let track_left = if snapshot.placement.is_left() {
        layout.bounds.left()
    } else {
        layout.bounds.right() - track_width
    };
    let track = Bounds::new(
        point(track_left, layout.bounds.top()),
        size(track_width, layout.bounds.size.height),
    );
    let track_height_f64 = f64::from(f32::from(track.size.height));
    let padding_top_f64 = f64::from(f32::from(snapshot.padding_top));
    let line_height_f64 = f64::from(f32::from(snapshot.line_height));
    let y = |row: usize| {
        let frac = ((padding_top_f64 + line_height_f64 * (row as f64)) / content_height_f64)
            .clamp(0.0, 1.0);
        track.top() + px((track_height_f64 * frac) as f32)
    };
    let foreground = state.editor_style.foreground;
    let mut merged: Vec<(OverviewRulerLane, Hsla, Pixels, Pixels)> = Vec::new();
    for (lane, color, rows) in &cache.rows {
        let (top, bottom) = (y(rows.start), y(rows.end));
        // A short mark grows around its centre and stays inside the track.
        let height = (bottom - top).max(MIN_OVERVIEW_RULER_MARK_HEIGHT);
        let top = (top + (bottom - top - height).half())
            .clamp(track.top(), (track.bottom() - height).max(track.top()));
        let color = color.unwrap_or(foreground);
        match merged.last_mut() {
            Some(last) if last.0 == *lane && last.1 == color && top <= last.3 + px(1.) => {
                last.3 = last.3.max(top + height);
            }
            _ => merged.push((*lane, color, top, top + height)),
        }
    }

    let third = track.size.width / 3.;
    merged
        .into_iter()
        .map(|(lane, color, top, bottom)| {
            let (left, width) = match lane {
                OverviewRulerLane::Left => (px(0.), third),
                OverviewRulerLane::Center => (third, third),
                OverviewRulerLane::Right => (third * 2., third),
                OverviewRulerLane::Full => (px(0.), track.size.width),
            };
            fill(
                Bounds::new(point(track.left() + left, top), size(width, bottom - top)),
                color,
            )
        })
        .collect()
}

/// Return the x and the width of a gutter column, relative to the input bounds.
///
/// From the text outward, a gutter holds a margin, then its columns in the
/// order of `gutter_order`. A gutter on the right is the mirror of one on the
/// left.
pub(super) fn gutter_column(
    last_layout: &LastLayout,
    folding: bool,
    column: GutterColumn,
) -> (Pixels, Pixels) {
    let width = |column| match column {
        GutterColumn::FoldIcons => fold_column_width(folding),
        GutterColumn::LineNumbers => line_number_column_width(last_layout, folding),
        GutterColumn::Icons => last_layout.gutter_icon_width,
        GutterColumn::Decorations => last_layout.gutter_decorations_width,
    };
    let inset = last_layout
        .gutter_order
        .iter()
        .take_while(|&&other| other != column)
        .fold(last_layout.gutter_gap, |inset, &other| inset + width(other));
    (
        gutter_column_x(last_layout, inset, width(column)),
        width(column),
    )
}

fn fold_column_width(folding: bool) -> Pixels {
    if folding {
        FOLD_ICON_HITBOX_WIDTH
    } else {
        px(0.)
    }
}

fn line_number_column_width(last_layout: &LastLayout, folding: bool) -> Pixels {
    last_layout.line_number_width
        - last_layout.gutter_icon_width
        - last_layout.gutter_decorations_width
        - last_layout.gutter_gap
        - fold_column_width(folding)
}

/// Return the x of a gutter column `inset` from the text, relative to the input bounds.
fn gutter_column_x(last_layout: &LastLayout, inset: Pixels, width: Pixels) -> Pixels {
    if last_layout.gutter_side.is_left() {
        last_layout.gutter_origin_x + last_layout.line_number_width - inset - width
    } else {
        last_layout.gutter_origin_x + inset
    }
}

/// Return the x of a line number `width` wide, aligned toward the text,
/// relative to the input bounds.
fn line_number_x(last_layout: &LastLayout, folding: bool, width: Pixels) -> Pixels {
    let (numbers_x, numbers_width) = gutter_column(last_layout, folding, GutterColumn::LineNumbers);
    if last_layout.gutter_side.is_left() {
        numbers_x + numbers_width - width
    } else {
        numbers_x
    }
}

/// Return the x of a gutter icon `size` wide, relative to the input bounds.
///
/// The rest of the icons' column is the gap toward the line numbers.
fn gutter_icon_x(last_layout: &LastLayout, folding: bool, size: Pixels) -> Pixels {
    let (column_x, column_width) = gutter_column(last_layout, folding, GutterColumn::Icons);
    let position = |column| {
        last_layout
            .gutter_order
            .iter()
            .position(|&other| other == column)
    };
    let inset = if position(GutterColumn::LineNumbers) < position(GutterColumn::Icons) {
        column_width - size
    } else {
        px(0.)
    };
    if last_layout.gutter_side.is_left() {
        column_x + column_width - inset - size
    } else {
        column_x + inset
    }
}

/// Return the x of the gutter decoration strip, `width` wide, relative to the
/// input bounds.
///
/// The rest of its column is the gap toward the line numbers.
fn gutter_decorations_x(last_layout: &LastLayout, folding: bool, width: Pixels) -> Pixels {
    let (column_x, column_width) = gutter_column(last_layout, folding, GutterColumn::Decorations);
    let position = |column| {
        last_layout
            .gutter_order
            .iter()
            .position(|&other| other == column)
    };
    let inset = if position(GutterColumn::LineNumbers) < position(GutterColumn::Decorations) {
        column_width - width
    } else {
        px(0.)
    };
    if last_layout.gutter_side.is_left() {
        column_x + column_width - inset - width
    } else {
        column_x + inset
    }
}

use super::MASK_CHAR;

/// Convert a byte offset in the original text to a byte offset in the masked display string.
///
/// The masked string consists of `MASK_CHAR` repeated once per character in the original text.
/// Since `MASK_CHAR` may be multi-byte in UTF-8, the byte offset in the masked string is
/// `char_index * MASK_CHAR.len_utf8()`.
pub(super) fn masked_display_offset(text: &Rope, original_offset: usize) -> usize {
    text.offset_to_char_index(original_offset) * MASK_CHAR.len_utf8()
}

/// Move the IME marked range (tracked against the original text) into the display text
/// coordinate space, so that a run boundary can't land inside a multi-byte `MASK_CHAR`
/// and panic text shaping on a non-char-boundary slice.
fn ime_marked_display_range(
    text: &Rope,
    marked_range: Option<Range<usize>>,
    masked: bool,
) -> Option<Range<usize>> {
    let marked = marked_range?;
    if masked {
        Some(masked_display_offset(text, marked.start)..masked_display_offset(text, marked.end))
    } else {
        Some(marked)
    }
}

/// Viewport capacity in display rows, independent of logical buffer lines.
///
/// Shared by both scroll-into-view paths (`layout_cursors` and
/// `scroll_to_with_padding`) so they agree on the visible-line count even
/// when soft-wrapped lines make logical and display rows diverge.
pub(super) fn viewport_visible_lines(viewport_height: Pixels, line_height: Pixels) -> usize {
    (viewport_height / line_height) as usize
}

/// Minimum pixel padding the cursor is kept clear of the viewport's
/// top/bottom edges before auto-scroll engages. Backs
/// [`InputBaseState::cursor_surrounding_lines`].
///
/// Auto-grow uses one line. Otherwise `None` falls back to the historical
/// heuristic ([`BOTTOM_MARGIN_ROWS`] lines, or one line on small
/// viewports); `Some(n)` uses `n` lines. The result is saturated against
/// half the viewport so an oversized override can't invert the
/// top/bottom thresholds into a scroll feedback loop. `visible_lines` is the
/// viewport capacity in display rows, independent of logical buffer lines.
pub(super) fn cursor_surrounding_padding(
    is_auto_grow: bool,
    override_lines: Option<usize>,
    visible_lines: usize,
    line_height: Pixels,
) -> Pixels {
    if is_auto_grow {
        return line_height;
    }
    let raw = match override_lines {
        Some(lines) => lines as f32 * line_height,
        None => {
            if visible_lines < BOTTOM_MARGIN_ROWS * 8 {
                line_height
            } else {
                BOTTOM_MARGIN_ROWS * line_height
            }
        }
    };
    // Saturate against half the viewport so top + bottom margins can coexist.
    let viewport_half = (visible_lines as f32 * line_height).half();
    raw.min(viewport_half)
}

/// Reveal the whole visual row without changing the usual edge clearance.
/// Reserve the row's height below its insertion position before allocating
/// top padding. A viewport shorter than a row can only align its start.
pub(super) fn reveal_row_f64(
    offset: f64,
    row_top: f64,
    line_height: f64,
    viewport_height: f64,
    edge_padding: f64,
) -> f64 {
    let row_height = line_height.min(viewport_height);
    let bottom = edge_padding.max(row_height).min(viewport_height);
    let top = edge_padding.min(viewport_height - bottom);
    offset
        .clamp(top - row_top, viewport_height - bottom - row_top)
        .min(0.0)
}

#[cfg(test)]
pub(super) fn reveal_row(
    offset: Pixels,
    row_top: Pixels,
    line_height: Pixels,
    viewport_height: Pixels,
    edge_padding: Pixels,
) -> Pixels {
    px(reveal_row_f64(
        f64::from(f32::from(offset)),
        f64::from(f32::from(row_top)),
        f64::from(f32::from(line_height)),
        f64::from(f32::from(viewport_height)),
        f64::from(f32::from(edge_padding)),
    ) as f32)
}

/// `height` rounded up to a whole device pixel.
fn ceil_to_device_pixel(height: Pixels, scale_factor: f32) -> Pixels {
    px((f32::from(height) * scale_factor).ceil() / scale_factor)
}

/// Scrollable height for content of `content_height` in a viewport of
/// `viewport_height`. Content that occupies no more device pixels than the
/// viewport fits: layout snaps bounds to device pixels (and its f32 math can
/// land a few ulps short), so a sub-device-pixel excess is not scrollable.
fn fit_content_height_f64(content_height: f64, viewport_height: f64, scale_factor: f32) -> f64 {
    let scale = f64::from(scale_factor);
    if (content_height * scale).round() <= (viewport_height * scale).round() {
        viewport_height
    } else {
        content_height
    }
}

#[cfg(test)]
fn fit_content_height(
    content_height: Pixels,
    viewport_height: Pixels,
    scale_factor: f32,
) -> Pixels {
    px(fit_content_height_f64(
        f64::from(f32::from(content_height)),
        f64::from(f32::from(viewport_height)),
        scale_factor,
    ) as f32)
}

/// Pixel height of the empty area below the last line in the editor's
/// scrollable region. Backs [`InputBaseState::scroll_beyond_last_line`].
///
/// `0` outside code-editor mode. Inside it, `None` is half the viewport
/// (floored at [`BOTTOM_MARGIN_ROWS`] line-heights); `Some(n)` is exactly
/// `n` line-heights.
fn empty_bottom_height(
    is_code_editor: bool,
    override_rows: Option<usize>,
    viewport_height: Pixels,
    line_height: Pixels,
) -> Pixels {
    if !is_code_editor {
        return px(0.);
    }
    match override_rows {
        Some(rows) => rows as f32 * line_height,
        None => viewport_height.half().max(BOTTOM_MARGIN_ROWS * line_height),
    }
}

/// What folded lines draw: a background across the editor, under the text,
/// and a placeholder after the text.
#[derive(Default)]
struct FoldedLines {
    backgrounds: Vec<PaintQuad>,
    placeholders: Vec<AnyElement>,
}

/// Layout information for fold icons.
struct FoldIconLayout {
    /// Hitbox for the line number area (used for hover detection)
    line_number_hitbox: Hitbox,
    /// List of (display_row, is_folded, icon_element) pairs for each fold candidate
    icons: Vec<(usize, bool, gpui::AnyElement)>,
}

/// Layout information for line decorations.
#[derive(Default)]
struct LineDecorationLayout {
    /// List of (top, height, color) background bands, top relative to the content origin
    backgrounds: Vec<(Pixels, Pixels, Hsla)>,
    /// List of (bounds, SVG asset path, color) gutter icons
    icons: Vec<(Bounds<Pixels>, SharedString, Hsla)>,
}

pub(super) struct TextElement<M: InputModeKind, R = ()> {
    pub(crate) state: Entity<InputBaseState<M>>,
    placeholder: SharedString,
    line_number_renderer: R,
}

impl<M: InputModeKind> TextElement<M> {
    pub(super) fn new(state: Entity<InputBaseState<M>>) -> Self {
        Self {
            state,
            placeholder: SharedString::default(),
            line_number_renderer: (),
        }
    }
}

impl<M: InputModeKind, R: EditorLineNumberRenderer> TextElement<M, R> {
    pub(super) fn with_line_number_renderer<T: EditorLineNumberRenderer>(
        self,
        renderer: T,
    ) -> TextElement<M, T> {
        TextElement {
            state: self.state,
            placeholder: self.placeholder,
            line_number_renderer: renderer,
        }
    }

    /// Set the placeholder text of the input field.
    pub(super) fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    fn paint_mouse_listeners(&mut self, hitbox: &Hitbox, window: &mut Window, _: &mut App) {
        // Text with room to scroll keeps the wheel from the scroll areas
        // around it; its own listener scrolls it in the bubble phase.
        window.on_mouse_event({
            let state = self.state.clone();
            let hitbox = hitbox.id;
            move |event: &gpui::ScrollEvent, phase, window, cx| {
                crate::scroll_bounce::observe_scroll(event, phase, window, cx);
                if phase.bubble() {
                    // All surrounding capture consumers have now checked
                    // the claim. Finish it before a token or fold child can
                    // stop bubble ahead of the input's normal scroll handler.
                    if let Some(start) = crate::scroll_bounce::take_scroll(hitbox, event, cx) {
                        state.update(cx, |state, _| state.wheel_start = start);
                    }
                    return;
                }
                let start = crate::scroll_bounce::scroll_start_pending(event, window, cx);
                state.update(cx, |state, cx| {
                    state.begin_scroll(event, cx);
                    state.wheel_taken = None;
                    state.wheel_start = start;
                });
                if !hitbox.should_handle_scroll(window) {
                    return;
                }
                let now = cx.background_executor().now();
                let claimed_around = crate::scroll_bounce::claimed_around(hitbox, window, cx);
                let (takes, held) = state.update(cx, |state, cx| {
                    let delta = state.wheel_pixels(event, window.line_height());
                    (
                        state.takes_scroll(event, delta, claimed_around, now, cx),
                        state.holds_scroll(event, now),
                    )
                });
                let takes = takes
                    && crate::scroll_bounce::claim_scroll(hitbox, None, held, event, window, cx);
                state.update(cx, |state, _| {
                    state.wheel_taken = Some(takes);
                    state.wheel_start = false;
                });
            }
        });

        // Every touch is offered as a drag first; that is how a tap's mouse
        // events are later told apart from a mouse's.
        window.on_mouse_event(move |event: &TouchDragEvent, phase, _, cx| {
            if phase.capture() && event.phase == TouchPhase::Started {
                crate::GlobalState::note_touch(cx);
            }
        });

        // A long press is touch's way to select: the word under the finger,
        // then whatever the finger sweeps over. Claiming it keeps the moves
        // out of the pan recognizer, so the input does not scroll instead.
        window.on_mouse_event({
            let state = self.state.clone();
            let hitbox = hitbox.clone();
            move |event: &LongPressEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                if event.phase == TouchPhase::Started {
                    if window.default_prevented() || !hitbox.is_hovered(window) {
                        return;
                    }
                    if !state.update(cx, |state, cx| state.on_long_press(event, window, cx)) {
                        return;
                    }
                    window.capture_long_press(&state);
                } else if !window.has_long_press_capture(&state) {
                    return;
                } else {
                    state.update(cx, |state, cx| {
                        state.on_long_press(event, window, cx);
                    });
                }
                window.prevent_default();
                cx.stop_propagation();
            }
        });

        window.on_mouse_event({
            let state = self.state.clone();

            move |event: &MouseMoveEvent, phase, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    state.update(cx, |state, cx| {
                        state.on_drag_move(event, window, cx);
                    });
                } else if phase.capture() {
                    state.update(cx, |state, cx| state.cancel_mouse_gesture(cx));
                }
            }
        });
        window.on_mouse_event({
            let state = self.state.clone();
            move |_: &gpui::MouseExitEvent, phase, _, cx| {
                if phase.capture() {
                    state.update(cx, |state, cx| state.cancel_mouse_gesture(cx));
                }
            }
        });

        window.on_mouse_event({
            let state = self.state.clone();
            move |_: &MouseUpEvent, phase, _, cx| {
                if !phase.bubble() {
                    return;
                }

                // Stop auto-scroll when mouse up, and also stop selecting.
                state.update(cx, |state, _| {
                    state.auto_scroll.stop();
                    state.selecting = false;
                    state.column_select_start = None;
                });
            }
        });
    }

    /// Lays out the carets and updates the scroll position for the active one.
    fn resolve_vertical_scroll_f64(
        &self,
        bounds_size: Size<Pixels>,
        line_height: Pixels,
        window: &Window,
        cx: &App,
    ) -> (f64, bool, bool) {
        let state = self.state.read(cx);
        let initial_x = state.scroll_handle.offset().x;
        let initial_y_f64 = state.effective_scroll_y_f64();

        let resized = state.last_bounds.is_some_and(|old| old.size != bounds_size)
            || state
                .last_layout
                .as_ref()
                .is_some_and(|old| old.line_height != line_height);
        let reveal_on_resize = resized
            && state.deferred_scroll_offset.is_none()
            && state.deferred_scroll_y_f64.is_none()
            && state.focus_handle.is_focused(window)
            && state.prepaint_caret_geometry.is_some_and(|old| {
                if old.resize_reveal_owned {
                    return (old.scroll_y_f64 - initial_y_f64).abs() <= f64::EPSILON
                        && old.scroll_offset().x == initial_x;
                }
                let caret = old.cursor_bounds();
                let viewport = old.input_bounds();
                let top = caret.top();
                let left = caret.left() + initial_x - old.scroll_offset().x;
                top >= viewport.top()
                    && top + caret.size.height <= viewport.bottom()
                    && left >= viewport.left()
                    && left + caret.size.width <= viewport.right()
            });

        if state.is_single_line() {
            return (0.0, reveal_on_resize, false);
        }

        let line_height_f64 = f64::from(f32::from(line_height));
        let display_rows = state.display_map.display_row_count();
        let empty_bottom = empty_bottom_height(
            state.is_code_editor(),
            state.scroll_beyond_last_line,
            bounds_size.height,
            line_height,
        );
        let scroll_height_f64 = fit_content_height_f64(
            display_rows as f64 * line_height_f64 + f64::from(f32::from(empty_bottom)),
            f64::from(f32::from(bounds_size.height)),
            window.scale_factor(),
        );
        let input_height_f64 = f64::from(f32::from(bounds_size.height));

        if let Some(deferred_y) = state.deferred_scroll_y_f64 {
            return (
                clamp_vertical_scroll_offset_f64(deferred_y, scroll_height_f64, input_height_f64),
                reveal_on_resize,
                false,
            );
        }
        if let Some(deferred) = state.deferred_scroll_offset {
            return (
                clamp_vertical_scroll_offset_f64(
                    f64::from(f32::from(deferred.y)),
                    scroll_height_f64,
                    input_height_f64,
                ),
                reveal_on_resize,
                false,
            );
        }

        let mut scroll_y = initial_y_f64;
        let mut resize_reveal_owned = false;

        let selection = *state.active_selection();
        let mut selected_range = selection;
        let mut cursor = selection.cursor_offset();
        if let Some(ime_marked_range) = &state.ime_marked_range {
            selected_range = (ime_marked_range.end..ime_marked_range.end).into();
            cursor = ime_marked_range.end;
        }
        let is_selected_all = selected_range.len() == state.text.len();
        let selection_changed = state.last_selected_range != Some(selected_range);
        let auto_scrolling = state.auto_scroll.is_active();
        if (selection_changed || reveal_on_resize) && !is_selected_all && !auto_scrolling {
            let display_row_for = |offset: usize| -> usize {
                if state.masked {
                    let row = state.text.offset_to_point(offset).row;
                    state.display_map.buffer_line_to_display_row(row)
                } else {
                    state
                        .display_map
                        .offset_to_display_row(offset, state.cursor_line_end_affinity)
                }
            };
            let top_bottom_margin = cursor_surrounding_padding(
                state.mode.is_auto_grow(),
                state.cursor_surrounding_lines,
                viewport_visible_lines(bounds_size.height, line_height),
                line_height,
            );
            let cursor_y_f64 = line_height_f64 * (display_row_for(cursor) as f64);
            scroll_y = reveal_row_f64(
                scroll_y,
                cursor_y_f64,
                line_height_f64,
                input_height_f64,
                f64::from(f32::from(top_bottom_margin)),
            );
            resize_reveal_owned = reveal_on_resize;

            if selection.reversed {
                let start_y_f64 = line_height_f64 * (display_row_for(selected_range.start) as f64);
                if scroll_y + start_y_f64 < 0.0 {
                    scroll_y = -start_y_f64;
                }
            } else {
                let end_y_f64 = line_height_f64 * (display_row_for(selected_range.end) as f64);
                if scroll_y + end_y_f64 <= 0.0 {
                    scroll_y = -end_y_f64;
                }
            }
        }

        (
            clamp_vertical_scroll_offset_f64(scroll_y, scroll_height_f64, input_height_f64),
            reveal_on_resize,
            resize_reveal_owned,
        )
    }

    fn layout_cursors(
        &self,
        last_layout: &LastLayout,
        bounds: &mut Bounds<Pixels>,
        scroll_size: Size<Pixels>,
        reveal_on_resize: bool,
        mut resize_reveal_owned: bool,
        cx: &mut App,
    ) -> (Vec<CursorRenderInfo>, Point<Pixels>, Option<usize>, bool) {
        let state = self.state.read(cx);

        let line_height = last_layout.line_height;
        let visible_range = &last_layout.visible_range;
        let lines = &last_layout.lines;

        let active_id = state.active_selection().id;
        let mut scroll_offset = state.scroll_handle.offset();
        let mut current_row = None;
        let mut cursor_infos: Vec<CursorRenderInfo> = Vec::with_capacity(state.selections.len());

        // Resolve a cursor or selection endpoint to viewport-local coordinates (`bounds.origin.y`
        // stays unscrolled, so `y` is relative to the top of `bounds`).
        let visible_buffer_lines = &last_layout.visible_buffer_lines;
        let caret_for = |row: usize, offset: usize, affinity: bool| -> Point<Pixels> {
            let line_first_display_row = state.display_map.buffer_line_to_display_row(row);
            if let Some(vi) = visible_buffer_lines.iter().position(|&bl| bl == row) {
                let line = &lines[vi];
                let line_start = last_layout.visible_line_byte_offsets[vi];
                let local = offset.saturating_sub(line_start);
                if let Some(pos) = line.position_for_index(local, last_layout, affinity) {
                    let sub_row = if f32::from(line_height) > 0.0 {
                        (f32::from(pos.y) / f32::from(line_height)).round() as usize
                    } else {
                        0
                    };
                    return point(
                        pos.x,
                        last_layout.display_row_y(line_first_display_row + sub_row),
                    );
                }
            }
            if state.masked {
                return point(px(0.), last_layout.display_row_y(line_first_display_row));
            }
            point(
                px(0.),
                last_layout
                    .display_row_y(state.display_map.offset_to_display_row(offset, affinity)),
            )
        };

        let cursor_height = 0.85 * line_height;

        for selection in state.selections.iter() {
            let is_active = selection.id == active_id;

            let mut selected_range = *selection;
            let mut cursor = selection.cursor_offset();
            if is_active {
                if let Some(ime_marked_range) = &state.ime_marked_range {
                    selected_range = (ime_marked_range.end..ime_marked_range.end).into();
                    cursor = ime_marked_range.end;
                }
            }
            let is_selected_all = selected_range.len() == state.text.len();

            // Buffer rows from the raw (pre-mask) offsets, used to locate the cursor line.
            let cursor_row = state.text.offset_to_point(cursor).row;

            // Skip inactive cursors that are far outside the visible range. The
            // active cursor is always processed so scroll tracking keeps working.
            if !is_active
                && (cursor_row + 2 < visible_range.start || cursor_row > visible_range.end + 2)
            {
                continue;
            }

            if state.masked {
                selected_range.start = masked_display_offset(&state.text, selected_range.start);
                selected_range.end = masked_display_offset(&state.text, selected_range.end);
                cursor = masked_display_offset(&state.text, cursor);
            }

            let affinity = is_active && state.cursor_line_end_affinity;
            let cursor_pos = caret_for(cursor_row, cursor, affinity);

            if is_active {
                current_row = Some(cursor_row);

                let selection_changed = state.last_selected_range != Some(*selection);
                // A mask change clears the last selection to ask for the caret, whatever is
                // selected.
                let mask_changed =
                    state.last_layout.is_some() && state.last_selected_range.is_none();
                let auto_scrolling = state.auto_scroll.is_active();
                if (selection_changed || reveal_on_resize) && (!is_selected_all || mask_changed) {
                    if selection_changed {
                        let safety_margin = match last_layout.text_align {
                            TextAlign::Left => RIGHT_MARGIN,
                            TextAlign::Right => px(0.),
                            TextAlign::Center => CURSOR_WIDTH,
                        };
                        scroll_offset.x = if scroll_offset.x + cursor_pos.x
                            > (last_layout.text_width - safety_margin)
                        {
                            last_layout.text_width - safety_margin - cursor_pos.x
                        } else if scroll_offset.x + cursor_pos.x < px(0.) {
                            -cursor_pos.x
                        } else {
                            scroll_offset.x
                        };
                    }

                    if !auto_scrolling {
                        resize_reveal_owned = reveal_on_resize;
                    }
                    let sel_start_row = state.text.offset_to_point(selection.start).row;
                    let sel_end_row = state.text.offset_to_point(selection.end).row;
                    let cursor_start = caret_for(sel_start_row, selected_range.start, false);
                    let cursor_end = caret_for(sel_end_row, selected_range.end, false);
                    if selection.reversed {
                        if selection_changed && scroll_offset.x + cursor_start.x < px(0.) {
                            scroll_offset.x = -cursor_start.x;
                        }
                    } else if selection_changed && scroll_offset.x + cursor_end.x <= px(0.) {
                        scroll_offset.x = -cursor_end.x;
                    }
                }
            }

            // Apply the final horizontal offset to every caret after cursor-follow and
            // deferred scrolling have been resolved, regardless of selection order.
            let cursor_x = bounds.left() + cursor_pos.x + last_layout.text_origin_x;
            cursor_infos.push(CursorRenderInfo {
                bounds: Bounds::new(
                    point(
                        cursor_x,
                        bounds.top() + cursor_pos.y + ((line_height - cursor_height) / 2.),
                    ),
                    size(CURSOR_WIDTH, cursor_height),
                ),
                is_active,
            });
        }

        if let Some(deferred_scroll_offset) = state.deferred_scroll_offset {
            scroll_offset.x = deferred_scroll_offset.x;
        }
        scroll_offset.x = clamp_horizontal_scroll_offset(
            scroll_offset.x,
            scroll_size.width,
            bounds.size.width,
            last_layout.text_align,
        );
        for info in &mut cursor_infos {
            info.bounds.origin.x += scroll_offset.x;
            if last_layout.text_align == TextAlign::Right {
                info.bounds.origin.x = info.bounds.origin.x.min(bounds.right() - CURSOR_WIDTH);
            }
        }

        bounds.origin.x += scroll_offset.x;

        (
            cursor_infos,
            scroll_offset,
            current_row,
            resize_reveal_owned,
        )
    }

    /// Layout the match range to a Path.
    pub(crate) fn layout_match_range(
        range: Range<usize>,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
    ) -> Option<Path> {
        let corners = Self::layout_range_corners(&range, last_layout)?;
        Self::fill_path(&corners, last_layout, bounds)
    }

    /// The filled shape around the `corners` of the rows of a range.
    fn fill_path(
        corners: &[Corners<Point<Pixels>>],
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
    ) -> Option<Path> {
        let points = frame_outline_points(corners);
        let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
        let mut builder = gpui::PathBuilder::fill();
        builder.move_to(origin + *points.first()?);
        for point in points.iter().skip(1) {
            builder.line_to(origin + *point);
        }
        builder.close();
        builder.build().ok()
    }

    /// Project a buffer range through the visible (non-folded) shaped lines.
    /// Half-open intersections give soft-wrap ends their trailing affinity and
    /// prevent ranges on later lines from painting an earlier line's first glyph.
    fn layout_range_corners(
        range: &Range<usize>,
        last_layout: &LastLayout,
    ) -> Option<Vec<Corners<Point<Pixels>>>> {
        let ranges = std::slice::from_ref(range);
        let corners = Self::layout_ranges_corners(ranges, last_layout, |row, range| {
            (row.x_for_index(range.start), row.x_for_index(range.end))
        });
        corners.into_iter().next().filter(|rows| !rows.is_empty())
    }

    /// The corners of each of the sorted, disjoint `ranges`, in one walk over the rows.
    /// `edges` finds the left and right of a part of a row.
    fn layout_ranges_corners(
        ranges: &[Range<usize>],
        last_layout: &LastLayout,
        edges: impl Fn(&InputLine, Range<usize>) -> (Pixels, Pixels),
    ) -> Vec<Vec<Corners<Point<Pixels>>>> {
        let visible = &last_layout.visible_range_offset;
        let mut corners = vec![Vec::new(); ranges.len()];
        // The first range that does not end above the row.
        let mut next = ranges.partition_point(|range| range.end <= visible.start);
        'lines: for ((&line_offset, line), (mut y, _)) in last_layout
            .visible_line_byte_offsets
            .iter()
            .zip(last_layout.lines.iter())
            .zip(last_layout.row_extents())
        {
            let mut offset = line_offset;
            for (row, shaped) in line.wrapped_lines.iter().enumerate() {
                if next == ranges.len() {
                    break 'lines;
                }
                #[cfg(test)]
                WALKED_ROWS.with(|count| count.set(count.get() + 1));

                let end = offset + shaped.len;
                let is_last = row + 1 == line.wrapped_lines.len();
                while let Some(range) = ranges.get(next).filter(|range| range.start <= end) {
                    let range = range.start.max(visible.start)..range.end.min(visible.end);
                    let start_ix = range.start.max(offset);
                    let end_ix = range.end.min(end);
                    // A selected newline has a one-space cell, including empty lines.
                    // A wrap boundary is not a newline and must not get such a cell.
                    let newline = is_last && range.start <= end && range.end > end;
                    if start_ix < end_ix || newline {
                        let row_x = line.row_x(row, last_layout.content_width);
                        let (left, right) = edges(shaped, start_ix - offset..end_ix - offset);
                        let left = row_x + left;
                        let right = row_x
                            + if newline {
                                shaped.width + last_layout.space_width
                            } else {
                                right
                            };
                        corners[next].push(Corners {
                            top_left: point(left, y),
                            top_right: point(right, y),
                            bottom_left: point(left, y + last_layout.line_height),
                            bottom_right: point(right, y + last_layout.line_height),
                        });
                    }
                    if range.end > end {
                        break;
                    }
                    next += 1;
                }
                offset = end;
                y += last_layout.line_height;
            }
        }
        corners
    }

    /// The buffer spans that have glyphs inside `content_mask`, in text order.
    ///
    /// A long line is one visible line, but most of it can be out of view.
    fn spans_in_view(
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        content_mask: Bounds<Pixels>,
    ) -> Vec<Range<usize>> {
        // Wider by more than a character, so that one cut by an edge counts.
        let origin_x = bounds.left() + last_layout.text_origin_x;
        let left = content_mask.left() - origin_x - last_layout.line_height;
        let right = content_mask.right() - origin_x + last_layout.line_height;
        let mut spans = Vec::new();
        for (&line_offset, line) in last_layout
            .visible_line_byte_offsets
            .iter()
            .zip(last_layout.lines.iter())
        {
            let mut offset = line_offset;
            for (ix, row) in line.wrapped_lines.iter().enumerate() {
                let x = line.row_x(ix, last_layout.content_width);
                let ranges = row.shaped_ranges_within(left - x..right - x).into_iter();
                spans.extend(ranges.map(|range| offset + range.start..offset + range.end));
                offset += row.len;
            }
        }
        spans
    }

    /// The corners and the color of the document highlights in view.
    fn layout_document_highlights(
        state: &InputBaseState<M>,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        content_mask: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Vec<(Vec<Corners<Point<Pixels>>>, Hsla)> {
        let spans = || Self::spans_in_view(last_layout, bounds, content_mask);
        let (ranges, colors): (Vec<_>, Vec<_>) =
            M::document_highlight_fills(state, spans, window, cx)
                .into_iter()
                .unzip();
        // An inlay hint beside a name is not a part of it.
        Self::layout_ranges_corners(&ranges, last_layout, InputLine::x_range_for_chars)
            .into_iter()
            .zip(colors)
            .filter(|(corners, _)| !corners.is_empty())
            .collect()
    }

    fn layout_range_decorations(
        &self,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        window: &Window,
        content_mask: Bounds<Pixels>,
        cx: &App,
    ) -> (Vec<(Path, Hsla)>, Vec<(Path, Hsla)>) {
        let state = self.state.read(cx);
        let mut fills = Vec::new();
        let mut frames = Vec::new();
        // Query separate buffer spans across folds instead of scanning annotations
        // in the hidden text between the first and last visible buffer offsets.
        let mut visible_spans: Vec<Range<usize>> = Vec::new();
        for (&offset, line) in last_layout
            .visible_line_byte_offsets
            .iter()
            .zip(last_layout.lines.iter())
        {
            let end = (offset + line.len() + 1).min(last_layout.visible_range_offset.end);
            if let Some(previous) = visible_spans.last_mut().filter(|span| span.end == offset) {
                previous.end = end;
            } else if offset < end {
                visible_spans.push(offset..end);
            }
        }
        // Below the fills of the application, which can stand for more than a name.
        let highlights =
            Self::layout_document_highlights(state, last_layout, bounds, content_mask, window, cx);
        for (corners, color) in highlights {
            if let Some(path) = Self::fill_path(&corners, last_layout, bounds) {
                fills.push((path, color));
            }
        }

        for decoration in state.extras.range_decorations(&visible_spans) {
            match decoration.style() {
                RangeDecorationStyle::Fill => {
                    let color = decoration
                        .color()
                        .unwrap_or(state.editor_style.foreground.opacity(0.12));
                    if let Some(path) =
                        Self::layout_match_range(decoration.range().clone(), last_layout, bounds)
                    {
                        fills.push((path, color));
                    }
                }
                RangeDecorationStyle::Frame => {
                    let color = decoration.color().unwrap_or(state.editor_style.foreground);
                    let Some(corners) = Self::layout_range_corners(decoration.range(), last_layout)
                    else {
                        continue;
                    };
                    let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
                    let corners = pad_frame_corners(&corners, px(1.));
                    let points = frame_outline_points(&corners)
                        .into_iter()
                        .map(|point| origin + point)
                        .collect::<Vec<_>>();
                    let (stroke_width, points) =
                        snap_frame_outline(&points, px(1.), window.scale_factor());
                    let points = clamp_frame_to_content_mask(points, stroke_width, content_mask);
                    let Some(first) = points.first().copied() else {
                        continue;
                    };
                    let mut builder = gpui::PathBuilder::stroke(stroke_width);
                    builder.move_to(first);
                    for point in points.iter().skip(1) {
                        builder.line_to(*point);
                    }
                    builder.close();
                    if let Ok(path) = builder.build() {
                        frames.push((path, color));
                    }
                }
            }
        }
        (fills, frames)
    }

    fn layout_search_matches(
        &self,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        cx: &mut App,
    ) -> Vec<(Path, bool)> {
        let state = self.state.read(cx);
        if !state.search_session.is_active() {
            return vec![];
        }
        let ranges = state.search_session.matcher.matched_ranges();
        let current_match_ix = state.search_session.matcher.current_match_index();

        // Matches are sorted and do not overlap, so only the ones that reach
        // into the visible range need a layout.
        let visible_range = &last_layout.visible_range_offset;
        let first = ranges.partition_point(|range| range.end <= visible_range.start);
        let mut paths = Vec::new();
        for (index, range) in ranges
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, range)| range.start < visible_range.end)
        {
            if let Some(path) = Self::layout_match_range(range.clone(), last_layout, bounds) {
                paths.push((path, current_match_ix == index));
            }
        }

        paths
    }

    /// Outline the brackets at the carets and their partners.
    fn layout_bracket_matches(
        &self,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        cx: &App,
    ) -> Vec<PaintQuad> {
        let state = self.state.read(cx);
        let mut outlines = Vec::new();
        let matches = state.bracket_matches();
        if matches.is_empty() {
            return outlines;
        }
        // Half the text color, so an outline is quieter than the bracket in it.
        let color = state.editor_style.foreground.opacity(0.5);
        let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
        let line_height = last_layout.line_height;
        for ((line, &line_offset), (mut y, _)) in last_layout
            .lines
            .iter()
            .zip(&last_layout.visible_line_byte_offsets)
            .zip(last_layout.row_extents())
        {
            // Most lines have no match, and a wrapped one can have many rows.
            let line_end = line_offset + line.len();
            let next = matches.partition_point(|range| range.end <= line_offset);
            if matches.get(next).is_none_or(|it| it.start >= line_end) {
                continue;
            }
            let mut offset = line_offset;
            for (row, shaped) in line.wrapped_lines.iter().enumerate() {
                let end = offset + shaped.len;
                let first = matches.partition_point(|range| range.end <= offset);
                for range in matches[first..]
                    .iter()
                    .take_while(|range| range.start < end)
                {
                    let (left, right) = shaped.x_range_for_chars(
                        range.start.max(offset) - offset..range.end.min(end) - offset,
                    );
                    // A wrapped row away from the viewport is not shaped and has no width.
                    if left < right {
                        let origin = origin + point(line.row_x(row, last_layout.content_width), y);
                        outlines.push(outline(
                            Bounds::new(
                                origin + point(left, px(0.)),
                                size(right - left, line_height),
                            ),
                            color,
                            BorderStyle::Solid,
                        ));
                    }
                }
                offset = end;
                y += line_height;
            }
        }
        outlines
    }

    fn layout_hover_highlight(
        &self,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        cx: &mut App,
    ) -> Option<Path> {
        let state = self.state.read(cx);
        let Some(symbol_range) = state.extras.hover_symbol_range() else {
            return None;
        };

        Self::layout_match_range(symbol_range, last_layout, bounds)
    }

    fn layout_document_colors(
        &self,
        document_colors: &[(Range<usize>, Hsla)],
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        _cx: &mut App,
    ) -> Vec<(Path, Hsla)> {
        let mut paths = vec![];
        for (range, color) in document_colors.iter() {
            if let Some(path) = Self::layout_match_range(range.clone(), last_layout, bounds) {
                paths.push((path, *color));
            }
        }

        paths
    }

    fn layout_selections(
        &self,
        last_layout: &LastLayout,
        bounds: &mut Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Path> {
        let state = self.state.read(cx);
        if !state.has_selection_focus(window, cx) {
            return vec![];
        }

        let active_id = state.active_selection().id;
        let mut paths = Vec::new();

        for selection in state.selections.iter() {
            let is_active = selection.id == active_id;
            let mut selected_range = *selection;

            // IME composition replaces the active selection with a collapsed
            // caret, so it never paints a selection highlight.
            if is_active {
                if let Some(ime_marked_range) = &state.ime_marked_range {
                    if !ime_marked_range.is_empty() {
                        selected_range = (ime_marked_range.end..ime_marked_range.end).into();
                    }
                }
            }
            if selected_range.is_empty() {
                continue;
            }

            if state.masked {
                selected_range.start = masked_display_offset(&state.text, selected_range.start);
                selected_range.end = masked_display_offset(&state.text, selected_range.end);
            }

            let (start_ix, end_ix) = if selected_range.start < selected_range.end {
                (selected_range.start, selected_range.end)
            } else {
                (selected_range.end, selected_range.start)
            };

            let range = start_ix.max(last_layout.visible_range_offset.start)
                ..end_ix.min(last_layout.visible_range_offset.end);

            if range.is_empty() {
                continue;
            }

            // A selected token shows its own selected state, so the text
            // highlight stops at its edges instead of painting behind it.
            let mut start = range.start;
            if state.tokens_visible() {
                let spans = state.token_spans();
                let first = spans.partition_point(|s| s.range().end <= range.start);
                for span in spans[first..]
                    .iter()
                    .take_while(|s| s.range().start < range.end)
                {
                    if start < span.range().start {
                        paths.extend(Self::layout_match_range(
                            start..span.range().start,
                            last_layout,
                            bounds,
                        ));
                    }
                    start = span.range().end.max(start);
                }
            }
            if start < range.end {
                paths.extend(Self::layout_match_range(
                    start..range.end,
                    last_layout,
                    bounds,
                ));
            }
        }

        paths
    }

    /// Calculate the visible range of lines in the viewport.
    ///
    /// Returns
    ///
    /// - visible_range: The visible range is based on unwrapped lines (Zero based).
    /// - visible_buffer_lines: Indices of non-hidden buffer lines within the visible range.
    /// - visible_top: The top position of the first visible line in the scroll viewport.
    /// - visible_display_rows: The display rows in the viewport.
    fn calculate_visible_range(
        &self,
        state: &InputBaseState<M>,
        line_height: Pixels,
        input_height: Pixels,
        scroll_top_f64: f64,
    ) -> (Range<usize>, Vec<usize>, usize, Pixels, Range<usize>) {
        // Add extra rows to avoid showing empty space when scroll to bottom.
        let extra_rows = 1;
        if state.is_single_line() {
            return (0..1, vec![0], 0, px(0.), 0..1);
        }

        let display_count = state.display_map.display_row_count();
        let buffer_line_count = state.display_map.buffer_line_count();
        if display_count == 0 || buffer_line_count == 0 {
            return (0..0, Vec::new(), 0, px(0.), 0..0);
        }

        // Display rows are uniformly `line_height` tall, so the visible window maps
        // directly to a display-row range in `f64` without losing precision past 2^24 px.
        let viewport_top = (-scroll_top_f64).max(0.0);
        let viewport_bottom = viewport_top + f64::from(f32::from(input_height));
        let line_height_f64 = f64::from(f32::from(line_height));
        let first_display =
            ((viewport_top / line_height_f64).floor() as usize).min(display_count - 1);
        let last_display =
            ((viewport_bottom / line_height_f64).ceil() as usize).min(display_count - 1);

        let start_line = state.display_map.display_row_to_buffer_line(first_display);
        let end_line = state.display_map.display_row_to_buffer_line(last_display);

        // Viewport-local y of the top of the first visible buffer line, above
        // the spacers standing above it.
        let anchor_display_row = match state
            .display_map
            .buffer_line_to_display_row_range(start_line)
        {
            Some(range) => {
                let (above, _) = state.display_map.spacer_rows_beside(start_line);
                range.start - above
            }
            None => first_display,
        };
        let visible_top =
            px(((anchor_display_row as f64) * line_height_f64 + scroll_top_f64) as f32);

        let visible_range = start_line..(end_line + 1 + extra_rows).min(buffer_line_count);

        // Collect non-hidden buffer lines within the visible range
        let mut visible_buffer_lines = Vec::with_capacity(visible_range.len());
        for ix in visible_range.clone() {
            if state.display_map.visible_wrap_row_count_for_buffer_line(ix) > 0 {
                visible_buffer_lines.push(ix);
            }
        }

        (
            visible_range,
            visible_buffer_lines,
            anchor_display_row,
            visible_top,
            first_display..last_display + 1,
        )
    }

    /// Return the complete gutter width and resolved gap for this frame.
    fn layout_line_numbers(
        &self,
        state: &InputBaseState<M>,
        text: &Rope,
        style: &TextStyle,
        window: &Window,
    ) -> (Pixels, Pixels) {
        // Reserve three digits for small documents, then follow the actual
        // line count up to seven digits.
        let line_number_len = if state.mode.line_number() {
            line_number_len(text.lines_len())
        } else {
            0
        };
        let (number_width, gap) =
            self.line_number_renderer
                .measure_line_numbers(line_number_len, style, window);

        let mut line_number_width = if state.mode.line_number() {
            Self::gutter_icon_width(state, window.line_height()) + number_width + gap
        } else if state.is_code_editor() {
            gap
        } else {
            px(0.)
        };

        if state.mode.is_folding() {
            // Add extra space for fold icons
            line_number_width += FOLD_ICON_HITBOX_WIDTH
        }

        (
            line_number_width + Self::gutter_decorations_width(state),
            gap,
        )
    }

    /// Return the width reserved for the gutter icons' column: an icon and its
    /// gap, while line numbers are shown and a line decoration provider has
    /// gutter icons.
    fn gutter_icon_width(state: &InputBaseState<M>, line_height: Pixels) -> Pixels {
        if state.mode.line_number() && state.extras.has_gutter_icons() {
            line_height * (GUTTER_ICON_SIZE + GUTTER_ICON_GAP)
        } else {
            px(0.)
        }
    }

    /// Return the width reserved for the gutter decoration strip's column: the
    /// strip and its gap, while a gutter decoration collection exists.
    fn gutter_decorations_width(state: &InputBaseState<M>) -> Pixels {
        state
            .extras
            .gutter_decorations_width()
            .map_or(px(0.), |width| width + GUTTER_DECORATION_GAP)
    }

    /// Where the text and the gutter start, and the width the gutter and a
    /// left scrollbar's clearance take from a field `width` wide:
    /// `(text_origin_x, gutter_origin_x, reserved_width)`.
    fn text_columns(
        state: &InputBaseState<M>,
        line_number_width: Pixels,
        width: Pixels,
        cx: &App,
    ) -> (Pixels, Pixels, Pixels) {
        let (mut text_origin_x, gutter_origin_x) = if state.gutter_side.is_left() {
            (line_number_width, px(0.))
        } else {
            (px(0.), width - line_number_width)
        };
        let mut reserved_width = line_number_width;
        if state.scrollbar_placement.is_left() {
            let clearance = (Scrollbar::vertical(&state.scroll_handle).full_width(cx)
                - state.editor_paddings.left)
                .max(RIGHT_MARGIN);
            if text_origin_x < clearance {
                reserved_width += clearance - text_origin_x;
                text_origin_x = clearance;
            }
        }
        (text_origin_x, gutter_origin_x, reserved_width)
    }

    /// The width the text wraps at in a text column `text_width` wide; `None`
    /// when it doesn't wrap.
    fn wrap_width(state: &InputBaseState<M>, text_width: Pixels) -> Option<Pixels> {
        (state.is_multi_line() && state.soft_wrap).then(|| text_width - RIGHT_MARGIN)
    }

    /// Layout shaped lines for whitespace indicators (space and tab).
    ///
    /// Returns `WhitespaceIndicators` with shaped lines for space and tab characters.
    fn layout_whitespace_indicators(
        state: &InputBaseState<M>,
        text_size: Pixels,
        style: &TextStyle,
        window: &mut Window,
        _cx: &App,
    ) -> Option<WhitespaceIndicators> {
        if !state.show_whitespaces {
            return None;
        }

        let invisible_color = state
            .editor_style
            .editor_invisible
            .unwrap_or(state.editor_style.muted_foreground);

        let space_font_size = text_size.half();
        let tab_font_size = text_size;

        let space_text = SharedString::new_static("•");
        let space = window.text_system().shape_line(
            space_text.clone(),
            space_font_size,
            &[TextRun {
                len: space_text.len(),
                font: style.font(),
                color: invisible_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        let tab_text = SharedString::new_static("→");
        let tab = window.text_system().shape_line(
            tab_text.clone(),
            tab_font_size,
            &[TextRun {
                len: tab_text.len(),
                font: style.font(),
                color: invisible_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        Some(WhitespaceIndicators { space, tab })
    }

    /// Compute inline completion ghost lines for rendering.
    ///
    /// Returns (first_line, ghost_lines) where:
    /// - first_line: Shaped text for the first line (goes after cursor on same line)
    /// - ghost_lines: Shaped lines for subsequent lines (shift content down)
    fn layout_inline_completion(
        state: &InputBaseState<M>,
        visible_range: &Range<usize>,
        font_size: Pixels,
        window: &mut Window,
        _cx: &App,
    ) -> (Option<ShapedLine>, Vec<ShapedLine>) {
        // Must be focused to show inline completion
        if !state.focus_handle.is_focused(window) {
            return (None, vec![]);
        }

        let Some(completion_item) = state.extras.inline_completion_item() else {
            return (None, vec![]);
        };

        // Get cursor row from cursor position
        let cursor_row = state.cursor_position().line as usize;

        // Only show if cursor row is visible
        if cursor_row < visible_range.start || cursor_row >= visible_range.end {
            return (None, vec![]);
        }

        let completion_text = &completion_item.insert_text;
        let completion_color = state.editor_style.muted_foreground.opacity(0.5);

        let text_style = window.text_style();
        let font = text_style.font();

        let lines: Vec<&str> = completion_text.split('\n').collect();
        if lines.is_empty() {
            return (None, vec![]);
        }

        // Shape first line (goes after cursor)
        let first_text: SharedString = lines[0].to_string().into();
        let first_line = if !first_text.is_empty() {
            let first_run = TextRun {
                len: first_text.len(),
                font: font.clone(),
                color: completion_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            Some(
                window
                    .text_system()
                    .shape_line(first_text, font_size, &[first_run], None),
            )
        } else {
            None
        };

        // Shape ghost lines (lines 2+ that shift content down)
        let ghost_lines: Vec<ShapedLine> = lines[1..]
            .iter()
            .map(|line_text| {
                let text: SharedString = line_text.to_string().into();
                let len = text.len().max(1); // Ensure at least 1 for empty lines
                let run = TextRun {
                    len,
                    font: font.clone(),
                    color: completion_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                // Use space for empty lines so they take up height
                let shaped_text = if text.is_empty() { " ".into() } else { text };
                window
                    .text_system()
                    .shape_line(shaped_text, font_size, &[run], None)
            })
            .collect();

        (first_line, ghost_lines)
    }

    /// Return (line_number_width, line_number_len)
    /// Layout fold icon hitboxes during prepaint phase.
    ///
    /// This creates hitboxes for the fold icon area, positioned between the line numbers and the text.
    /// Icons are created and prepainted here to avoid panics.
    /// Bars and boundary pills for gutter decorations, in the strip at `origin_x`
    /// before the line numbers. Rows below `ghost_rows.0` move down by the
    /// inline completion's ghost lines, `ghost_rows.1` tall, as line numbers do.
    fn layout_gutter_decorations(
        &self,
        origin_x: Pixels,
        bounds: &Bounds<Pixels>,
        viewport: &Bounds<Pixels>,
        last_layout: &LastLayout,
        ghost_rows: Option<(usize, Pixels)>,
        cx: &App,
    ) -> Vec<PaintQuad> {
        let state = self.state.read(cx);
        let Some(width) = state.extras.gutter_decorations_width() else {
            return Vec::new();
        };
        let line_height = last_layout.line_height;
        let span = visible_buffer_span(&state.text, &state.display_map, &last_layout.visible_range);
        let top = |row: usize| {
            let ghost = ghost_rows
                .filter(|(after, _)| row > *after)
                .map_or(px(0.), |(_, height)| height);
            bounds.origin.y + last_layout.display_row_y(row) + ghost
        };
        let bar = |rows: Range<usize>, color: Hsla| {
            let bottom = top(rows.end.saturating_sub(1).max(rows.start)) + line_height;
            fill(
                Bounds::from_corners(
                    point(origin_x, top(rows.start)),
                    point(origin_x + width, bottom),
                ),
                color,
            )
        };

        let foreground = state.editor_style.foreground;
        state
            .extras
            // One past the end, so a boundary below the last visible line is found.
            .gutter_decorations(span.start..span.end + 1)
            .into_iter()
            .flat_map(|decoration| {
                let color = decoration.color().unwrap_or(foreground);
                let mut marks = SmallVec::<[PaintQuad; 2]>::new();
                match decoration_rows(&state.text, &state.display_map, decoration.range()) {
                    DecorationRows::Lines {
                        rows,
                        folded_start: false,
                    } => marks.push(bar(rows, color)),
                    // The fold's row takes the folded color, the visible rest the
                    // decoration's own.
                    DecorationRows::Lines {
                        rows,
                        folded_start: true,
                    } => {
                        let folded = decoration.folded_color().unwrap_or(color);
                        marks.push(bar(rows.start..rows.start + 1, folded));
                        if rows.len() > 1 {
                            marks.push(bar(rows.start + 1..rows.end, color));
                        }
                    }
                    DecorationRows::Boundary(row) => marks.push(
                        fill(
                            Bounds::new(
                                point(origin_x, top(row) - GUTTER_BOUNDARY_MARK_HEIGHT.half()),
                                size(width, GUTTER_BOUNDARY_MARK_HEIGHT),
                            ),
                            color,
                        )
                        .corner_radii(width.half()),
                    ),
                }
                marks
            })
            .filter(|mark| {
                mark.bounds.bottom() >= viewport.top() && mark.bounds.top() <= viewport.bottom()
            })
            .collect()
    }

    fn layout_fold_icons(
        &self,
        origin_x: Pixels,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        window: &mut Window,
        cx: &mut App,
    ) -> FoldIconLayout {
        // First pass: collect fold information from state
        struct FoldInfo {
            buffer_line: usize,
            is_folded: bool,
            display_row: usize,
            offset_y: Pixels,
        }

        let line_number_hitbox = window.insert_hitbox(
            Bounds::new(
                point(
                    origin_x + last_layout.gutter_origin_x,
                    bounds.origin.y + last_layout.visible_top,
                ),
                size(last_layout.line_number_width, bounds.size.height),
            ),
            HitboxBehavior::Normal,
        );

        let mut icon_layout = FoldIconLayout {
            line_number_hitbox,
            icons: vec![],
        };

        let fold_infos: Vec<FoldInfo> = {
            let state = self.state.read(cx);
            if !state.mode.is_folding() {
                return icon_layout;
            }

            let mut infos = Vec::with_capacity(last_layout.visible_buffer_lines.len());
            for (&buffer_line, (offset_y, _)) in last_layout
                .visible_buffer_lines
                .iter()
                .zip(last_layout.row_extents())
            {
                if state.display_map.is_fold_candidate(buffer_line) {
                    let is_folded = state.display_map.is_folded_at(buffer_line);
                    infos.push(FoldInfo {
                        buffer_line,
                        is_folded,
                        display_row: buffer_line,
                        offset_y,
                    });
                }
            }

            infos
        }; // state is dropped here

        // Second pass: create and prepaint icons
        let line_height = last_layout.line_height;
        let (fold_icon_x, _) = gutter_column(last_layout, true, GutterColumn::FoldIcons);
        let icon_relative_pos = point(
            (FOLD_ICON_HITBOX_WIDTH - FOLD_ICON_WIDTH).half(),
            (line_height - FOLD_ICON_WIDTH).half(),
        );

        for (ix, info) in fold_infos.iter().enumerate() {
            // Position fold icon between the line numbers and the text.
            // Use origin_x (unscrolled) so icons stay fixed in the gutter during horizontal scroll.
            let fold_icon_bounds = Bounds::new(
                point(
                    origin_x + icon_relative_pos.x + fold_icon_x,
                    bounds.origin.y + icon_relative_pos.y + info.offset_y,
                ),
                size(FOLD_ICON_HITBOX_WIDTH, line_height),
            );

            // Create and prepaint icon
            let child = self
                .state
                .read(cx)
                .editor_style
                .fold_icon_renderer
                .as_ref()
                .map(|render| render(ix, info.is_folded))
                .unwrap_or_else(|| {
                    let (path, svg) = if info.is_folded {
                        ("input-fold-chevron-right", FOLD_CHEVRON_RIGHT_SVG)
                    } else {
                        ("input-fold-chevron-down", FOLD_CHEVRON_DOWN_SVG)
                    };
                    gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            let color = window.text_style().color;
                            let _ = window.paint_svg(
                                bounds,
                                path.into(),
                                Some(svg),
                                gpui::TransformationMatrix::default(),
                                color,
                                cx,
                            );
                        },
                    )
                    .size(FOLD_ICON_WIDTH)
                    .into_any_element()
                });
            let mut icon = gpui::div()
                .id(("fold", ix))
                .size(FOLD_ICON_WIDTH)
                .child(child)
                .on_mouse_down(MouseButton::Left, {
                    let state = self.state.clone();
                    let buffer_line = info.buffer_line;
                    move |_, _: &mut Window, cx: &mut App| {
                        cx.stop_propagation();

                        state.update(cx, |state, cx| {
                            state.display_map.toggle_fold(buffer_line);
                            cx.notify();
                        });
                    }
                })
                .into_any_element();

            icon.prepaint_as_root(
                fold_icon_bounds.origin,
                fold_icon_bounds.size.into(),
                window,
                cx,
            );

            icon_layout
                .icons
                .push((info.display_row, info.is_folded, icon));
        }

        icon_layout
    }

    /// The background of each folded line and the placeholder right after
    /// its text, as set with `set_fold_background` and
    /// `set_fold_placeholder_renderer`.
    fn layout_folded_lines(
        &self,
        original_x: Pixels,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        window: &mut Window,
        cx: &mut App,
    ) -> FoldedLines {
        let mut folded_lines = FoldedLines::default();
        let line_height = last_layout.line_height;
        let (background, render, folded) = {
            let state = self.state.read(cx);
            if !state.mode.is_folding()
                || state.fold_background.is_none() && state.fold_placeholder_renderer.is_none()
            {
                return folded_lines;
            }

            // Each folded line on screen, the top of its first row, how many
            // rows it wraps to, and where its text ends.
            let mut folded = Vec::new();
            for ((line, &buffer_line), (top, _)) in last_layout
                .lines
                .iter()
                .zip(last_layout.visible_buffer_lines.iter())
                .zip(last_layout.row_extents())
            {
                let rows = line.wrapped_lines.len();
                if state.display_map.is_folded_at(buffer_line)
                    && let Some(last) = line.wrapped_lines.last()
                {
                    let end = line.row_x(rows - 1, last_layout.content_width) + last.width;
                    folded.push((buffer_line, top, rows, end));
                }
            }
            (
                state.fold_background,
                state.fold_placeholder_renderer.clone(),
                folded,
            )
        };

        let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
        for (buffer_line, top, rows, end) in folded {
            if let Some(color) = background {
                let bounds = Bounds::new(
                    point(original_x, bounds.origin.y + top),
                    size(bounds.size.width, rows * line_height),
                );
                folded_lines.backgrounds.push(fill(bounds, color));
            }
            let Some(render) = render.as_ref() else {
                continue;
            };
            // Centered on the row, but only the placeholder itself takes the
            // pointer and the click.
            let unfold = gpui::div()
                .id(("fold-placeholder", buffer_line))
                .cursor_pointer()
                .child(render(buffer_line))
                .on_mouse_down(MouseButton::Left, {
                    let state = self.state.clone();
                    move |_, _: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                        state.update(cx, |state, cx| {
                            state.display_map.set_folded(buffer_line, false);
                            cx.notify();
                        });
                    }
                });
            let mut placeholder = gpui::div()
                .h(line_height)
                .flex()
                .items_center()
                .child(unfold)
                .into_any_element();
            placeholder.prepaint_as_root(
                origin + point(end, top + (rows - 1) * line_height),
                size(gpui::AvailableSpace::MinContent, line_height.into()),
                window,
                cx,
            );
            folded_lines.placeholders.push(placeholder);
        }
        folded_lines
    }

    /// Ask the spacer provider for the spacers of every line, when the rows have
    /// moved since it was last asked or it was told to be asked again.
    ///
    /// The provider is asked outside of any update of the state, so it may read
    /// this editor as well as others.
    fn ask_for_spacers(&self, cx: &mut App) {
        let (provider, lines, version) = {
            let state = self.state.read(cx);
            let version = state.display_map.rows_version();
            if state.spacers_asked == Some(version) {
                return;
            }
            (
                state.extras.spacer_provider(),
                0..state.display_map.buffer_line_count(),
                version,
            )
        };
        let spacers = provider
            .map(|provider| provider.spacers(lines, cx))
            .unwrap_or_default();
        self.state.update(cx, |state, _| {
            state.display_map.set_spacers(spacers);
            state.spacers_asked = Some(version);
        });
    }

    /// Layout line decoration backgrounds and gutter icons for the visible rows.
    ///
    /// Gutter icons are only laid out while their column has a width.
    fn layout_line_decorations(
        &self,
        origin_x: Pixels,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        cx: &App,
    ) -> LineDecorationLayout {
        let (Some(&first), Some(&last)) = (
            last_layout.visible_buffer_lines.first(),
            last_layout.visible_buffer_lines.last(),
        ) else {
            return LineDecorationLayout::default();
        };
        let state = self.state.read(cx);
        let decorations = state.extras.line_decorations(first..last + 1, cx);
        if decorations.is_empty() {
            return LineDecorationLayout::default();
        }

        let line_height = last_layout.line_height;
        let rows: Vec<_> = last_layout.row_extents().collect();
        let icon_size = line_height * GUTTER_ICON_SIZE;
        let icon_x = origin_x + gutter_icon_x(last_layout, state.mode.is_folding(), icon_size);

        let mut layout = LineDecorationLayout::default();
        for decoration in &decorations {
            let Ok(ix) = last_layout
                .visible_buffer_lines
                .binary_search(&decoration.row())
            else {
                continue;
            };
            let Some(&(top, height)) = rows.get(ix) else {
                continue;
            };
            if let Some(color) = decoration.background() {
                layout.backgrounds.push((top, height, color));
            }
            if let Some((icon, color)) = decoration.gutter_icon()
                && last_layout.gutter_icon_width > px(0.)
            {
                let origin = point(
                    icon_x,
                    bounds.origin.y + top + (line_height - icon_size).half(),
                );
                let bounds = Bounds::new(origin, size(icon_size, icon_size));
                layout.icons.push((bounds, icon.clone(), color));
            }
        }
        layout
    }

    /// Paint fold icons using prepaint hitboxes.
    ///
    /// This handles:
    /// - Rendering fold icons (chevron-right for folded, chevron-down for expanded)
    /// - Mouse click handling to toggle fold state
    /// - Cursor style changes on hover
    /// - Only show icon on hover or for current line
    fn paint_fold_icons(
        &mut self,
        fold_icon_layout: &mut FoldIconLayout,
        current_row: Option<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // The gutter is not text: show the arrow there, as code editors do,
        // rather than the text cursor of the editor around it.
        window.set_cursor_style(
            gpui::CursorStyle::Arrow,
            &fold_icon_layout.line_number_hitbox,
        );
        let is_hovered = fold_icon_layout.line_number_hitbox.is_hovered(window);
        if !fold_icon_layout.icons.is_empty() {
            // Mouse moves do not repaint the editor, so repaint when the pointer
            // enters or leaves the gutter to show or hide the hover chevrons.
            let hitbox = fold_icon_layout.line_number_hitbox.clone();
            let entity_id = self.state.entity_id();
            window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() && hitbox.is_hovered(window) != is_hovered {
                    cx.notify(entity_id);
                }
            });
        }
        for (display_row, is_folded, icon) in fold_icon_layout.icons.iter_mut() {
            let is_current_line = current_row == Some(*display_row);

            if !is_hovered && !is_current_line && !*is_folded {
                continue;
            }

            icon.paint(window, cx);
        }
    }

    fn token_element(
        &self,
        token: &super::InlineTokenContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        use gpui::{
            InteractiveElement as _, StatefulInteractiveElement as _, prelude::FluentBuilder as _,
        };
        let presentation = self.state.read(cx).token_presentation.clone();
        let child = presentation.render(token, window, cx);
        // Preserve interaction state only for the same token occurrence and
        // hover eligibility. Replacements and re-enabling start fresh.
        let start = token.range().start;
        let down_state = self.state.clone();
        let click_state = self.state.clone();
        let move_state = self.state.clone();
        let hover_state = self.state.clone();
        let hover_token = token.token().clone();
        let disabled = token.is_disabled();
        let hover_enabled = presentation.has_hover_listener() && !disabled;
        let id = gpui::ElementId::from(("inline-token", start));
        let id = gpui::ElementId::from((id, token.token().id().clone()));
        let id = gpui::ElementId::from((id, token.token().text().clone()));
        let id = gpui::ElementId::from((id, token.token().label().clone()));
        let id = gpui::ElementId::from((
            id,
            gpui::SharedString::from(if hover_enabled {
                "hover-enabled"
            } else {
                "hover-disabled"
            }),
        ));
        let accessible = presentation.has_listener() && !disabled;
        let accessible_state = self.state.clone();
        gpui::div()
            .id(id)
            .flex()
            .items_center()
            .h(token.line_height())
            .max_w(token.available_width())
            .overflow_hidden()
            // A token is an object, not text: the arrow, never the I-beam.
            .cursor_default()
            .when(accessible, |this| {
                this.role(gpui::Role::Button)
                    .aria_label(token.token().label().clone())
                    .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
                        let state = accessible_state.read(cx);
                        let activation = state
                            .token_spans()
                            .iter()
                            .find(|s| s.range().start == start)
                            .and_then(|span| {
                                state.range_to_bounds(&span.range()).and_then(|bounds| {
                                    state.token_activation(
                                        start,
                                        bounds,
                                        gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent {
                                            bounds,
                                            ..Default::default()
                                        }),
                                    )
                                })
                            });
                        if let Some((listener, event)) = activation {
                            listener(&event, window, cx);
                        }
                    })
            })
            .capture_any_mouse_down(move |_, window, cx| {
                if disabled {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .capture_any_mouse_up(move |_, window, cx| {
                if disabled {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .capture_key_down(move |_, _, cx| {
                if disabled {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                if window.default_prevented() {
                    return;
                }
                down_state.update(cx, |state, cx| {
                    state.pressed_token = None;
                    if event.click_count == 2 {
                        if let Some(span) = state
                            .token_spans()
                            .iter()
                            .find(|s| s.range().start == start)
                        {
                            state.set_selected_range(span.range(), cx);
                            state.focus(window, cx);
                            window.prevent_default();
                        }
                    } else if event.click_count == 1
                        && !event.modifiers.shift
                        && !event.modifiers.alt
                    {
                        state.pressed_token =
                            Some((start, state.document_revision, event.position));
                    }
                });
            })
            .on_mouse_move(move |event, _, cx| {
                move_state.update(cx, |state, _| {
                    if state.pressed_token.as_ref().is_some_and(|(_, _, p)| {
                        (event.position.x - p.x).abs() + (event.position.y - p.y).abs() > px(4.)
                    }) {
                        state.pressed_token = None;
                    }
                });
            })
            .on_click(move |event, window, cx| {
                let activation = click_state.update(cx, |state, cx| {
                    let (pressed, revision, _) = state.pressed_token.take()?;
                    if pressed != start || revision != state.document_revision {
                        return None;
                    }
                    if event.modifiers().shift || event.modifiers().alt {
                        return None;
                    }
                    let span = state
                        .token_spans()
                        .iter()
                        .find(|s| s.range().start == start)?
                        .clone();
                    // A click selects the whole token; opening it is the
                    // listener's decision.
                    state.set_selected_range(span.range(), cx);
                    let bounds = state.range_to_bounds(&span.range())?;
                    state.token_activation(start, bounds, event.clone())
                });
                if let Some((listener, event)) = activation {
                    listener(&event, window, cx);
                }
            })
            .on_hover(move |hovered, window, cx| {
                // Hover never selects or edits; it only reports presence so the
                // application can show a tooltip or run custom logic.
                let hovered = *hovered;
                let activation = hover_state.update(cx, |state, _| {
                    // Anchor to the real laid-out token rect, not the
                    // range-to-bounds guess: a token at a soft-wrap boundary
                    // would otherwise report a zero/negative width or a
                    // two-row height.
                    let bounds = if hovered {
                        state.token_bounds.get(&start).copied()?
                    } else {
                        // Exits use entry geometry even if an earlier callback
                        // removed the token and its current bounds.
                        Bounds::default()
                    };
                    state.token_hover(start, bounds, hovered, Some(&hover_token))
                });
                if let Some((listener, event)) = activation {
                    listener(&event, window, cx);
                }
            })
            .child(child)
            .into_any_element()
    }

    fn measure_tokens(
        &self,
        width: Pixels,
        line_height: Pixels,
        viewport: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> std::collections::HashMap<usize, (AnyElement, Size<Pixels>)> {
        let style = window.text_style();
        let state = self.state.read(cx);
        let key = (
            style.font(),
            style.font_size.to_pixels(window.rem_size()),
            width,
            line_height,
            state.is_single_line() || !state.soft_wrap,
        );
        if !state.tokens_visible() {
            if state.token_layout_cache.is_none() {
                let mut exit = self.state.update(cx, |state, _| {
                    state.token_bounds.clear();
                    state.reconcile_token_hover()
                });
                while let Some((listener, event)) = exit {
                    listener(&event, window, cx);
                    exit = self
                        .state
                        .update(cx, |state, _| state.reconcile_token_hover());
                }
                return Default::default();
            }
            self.state.update(cx, |state, cx| {
                state.display_map.set_inline_metrics(Rc::from([]), cx)
            });
            let mut exit = self.state.update(cx, |state, _| {
                state.token_bounds.clear();
                state.reconcile_token_hover()
            });
            while let Some((listener, event)) = exit {
                listener(&event, window, cx);
                exit = self
                    .state
                    .update(cx, |state, _| state.reconcile_token_hover());
            }
            return Default::default();
        }
        let revision = state.document_revision;
        let cache = state.token_layout_cache.as_ref();
        let all = cache.is_none_or(|cache| {
            cache.key.as_ref() != Some(&key)
                || cache.revision != revision
                || state
                    .token_spans()
                    .iter()
                    .any(|span| !cache.widths.contains_key(span.token()))
        });
        let scroll_y = state
            .deferred_scroll_y_f64
            .unwrap_or_else(|| state.effective_scroll_y_f64());
        let (visible, _, _, _, _) =
            self.calculate_visible_range(state, line_height, viewport, scroll_y);
        let start = state.text.line_start_offset(visible.start);
        let end = state.text.line_end_offset(visible.end.saturating_sub(1));
        let spans = state.token_spans();
        let first = if all {
            0
        } else {
            spans.partition_point(|s| s.range().end <= start)
        };
        let contexts: Vec<_> = spans[first..]
            .iter()
            .take_while(|s| all || s.range().start <= end)
            .filter(|span| {
                let range = span.range();
                (range.start <= end && range.end >= start)
                    || cache.is_none_or(|cache| {
                        cache.key.as_ref() != Some(&key) || !cache.widths.contains_key(span.token())
                    })
            })
            .map(|span| state.token_context(span, line_height, width))
            .collect();
        let mut elements = std::collections::HashMap::new();
        let mut measured = Vec::new();
        for token in contexts {
            let mut element = self.token_element(&token, window, cx);
            let size = element.layout_as_root(
                size(
                    gpui::AvailableSpace::MaxContent,
                    gpui::AvailableSpace::Definite(line_height),
                ),
                window,
                cx,
            );
            measured.push((token.token().clone(), size.width.min(width).max(px(1.))));
            elements.insert(token.range().start, (element, size));
        }
        self.state.update(cx, |state, cx| {
            let mut cache = state.token_layout_cache.take().unwrap_or_default();
            let mut changed = cache.key.as_ref() != Some(&key) || cache.revision != revision;
            if cache.key.as_ref() != Some(&key) {
                cache.widths.clear();
            }
            for (token, width) in measured {
                changed |= cache.widths.get(&token) != Some(&width);
                cache.widths.insert(token, width);
            }
            cache.key = Some(key);
            if changed {
                let spans = state.token_spans();
                let tokens: std::collections::HashSet<_> =
                    spans.iter().map(|s| s.token()).collect();
                cache.widths.retain(|token, _| tokens.contains(token));
                cache.metrics = spans
                    .iter()
                    .filter_map(|span| {
                        cache
                            .widths
                            .get(span.token())
                            .map(|width| (span.range(), *width))
                    })
                    .collect();
                cache.revision = revision;
                if state.is_single_line() || !state.soft_wrap {
                    let mut rows: Vec<_> = spans
                        .iter()
                        .map(|s| state.text.offset_to_point(s.range().start).row)
                        .collect();
                    rows.push(state.display_map.longest_row());
                    rows.sort_unstable();
                    rows.dedup();
                    cache.unwrapped_width = rows
                        .into_iter()
                        .map(|row| {
                            let start = state.text.line_start_offset(row);
                            let text = state.text.slice_line(row).to_string();
                            let mut offset = 0;
                            let mut width = px(0.);
                            let first = spans.partition_point(|s| s.range().end <= start);
                            for span in spans[first..]
                                .iter()
                                .take_while(|s| s.range().start < start + text.len())
                            {
                                let local = span.range().start - start..span.range().end - start;
                                let part = &text[offset..local.start];
                                width += window
                                    .text_system()
                                    .shape_line(
                                        part.to_owned().into(),
                                        style.font_size.to_pixels(window.rem_size()),
                                        &[style.to_run(part.len())],
                                        None,
                                    )
                                    .width;
                                width +=
                                    cache.widths.get(span.token()).copied().unwrap_or_default();
                                offset = local.end;
                            }
                            let part = &text[offset..];
                            width
                                + window
                                    .text_system()
                                    .shape_line(
                                        part.to_owned().into(),
                                        style.font_size.to_pixels(window.rem_size()),
                                        &[style.to_run(part.len())],
                                        None,
                                    )
                                    .width
                        })
                        .max()
                        .unwrap_or_default();
                }
            }
            let metrics = cache.metrics.clone();
            state.token_layout_cache = Some(cache);
            state.display_map.set_inline_metrics(metrics, cx);
            if state.mode.is_auto_grow() {
                let rows = state.mode.rows();
                state.mode.update_auto_grow(&state.display_map);
                if state.mode.rows() != rows {
                    cx.notify();
                }
            }
        });
        elements
    }

    fn layout_token_lines(
        state: &InputBaseState<M>,
        last_layout: &LastLayout,
        font_size: Pixels,
        runs: &[TextRun],
        window: &mut Window,
    ) -> Vec<LineLayout> {
        use crate::input::display_map::InlineFragment;
        let spans = state.token_spans();
        let cache = state
            .token_layout_cache
            .as_ref()
            .expect("tokens measured before shaping");
        let mut run_offset = 0;
        last_layout
            .visible_buffer_lines
            .iter()
            .map(|&row| {
                let line_start = state.text.line_start_offset(row);
                let text: String = state.text.slice_line(row).into();
                let ranges = if state.is_single_line() {
                    smallvec::smallvec![0..text.len()]
                } else {
                    state
                        .display_map
                        .line(row)
                        .expect("prepared line")
                        .wrapped_lines
                        .clone()
                };
                let mut lines: SmallVec<[InputLine; 1]> = SmallVec::new();
                for range in ranges {
                    let mut fragments = Vec::new();
                    let mut offset = range.start;
                    let mut x = px(0.);
                    let first =
                        spans.partition_point(|s| s.range().end <= line_start + range.start);
                    for span in spans[first..]
                        .iter()
                        .take_while(|s| s.range().start < line_start + range.end)
                    {
                        let local = span.range().start - line_start..span.range().end - line_start;
                        if offset < local.start {
                            let part = offset..local.start;
                            let shaped = window.text_system().shape_line(
                                text[part.clone()].to_owned().into(),
                                font_size,
                                &runs_for_range(runs, run_offset, &part),
                                None,
                            );
                            let width = shaped.width;
                            fragments.push(InlineFragment {
                                range: part.start - range.start..part.end - range.start,
                                x,
                                width,
                                text: Some(shaped),
                                cells: None,
                                caret_before: false,
                            });
                            x += width;
                        }
                        let width = cache.widths.get(span.token()).copied().unwrap_or_default();
                        fragments.push(InlineFragment {
                            range: local.start - range.start..local.end - range.start,
                            x,
                            width,
                            text: None,
                            cells: None,
                            caret_before: false,
                        });
                        x += width;
                        offset = local.end;
                    }
                    if offset < range.end {
                        let part = offset..range.end;
                        let shaped = window.text_system().shape_line(
                            text[part.clone()].to_owned().into(),
                            font_size,
                            &runs_for_range(runs, run_offset, &part),
                            None,
                        );
                        let width = shaped.width;
                        fragments.push(InlineFragment {
                            range: part.start - range.start..part.end - range.start,
                            x,
                            width,
                            text: Some(shaped),
                            cells: None,
                            caret_before: false,
                        });
                    }
                    lines.push(InputLine::inline(text[range].to_owned().into(), fragments));
                }
                let indent = state.display_map.line(row).map_or(0, |line| line.indent);
                let wrap_indent = if indent > 0 && lines.len() > 1 {
                    let bytes = text
                        .char_indices()
                        .nth(indent as usize)
                        .map_or(text.len(), |(ix, _)| ix);
                    lines[0].x_for_index(bytes)
                } else {
                    px(0.)
                };
                run_offset += text.len() + 1;
                LineLayout::new()
                    .inline_lines(lines)
                    .wrap_indent(wrap_indent)
            })
            .collect()
    }

    /// Asks the scroll containers around a focused input to bring it into
    /// view, once when it gains focus and again whenever the fully visible
    /// part of the window changes, so manual scrolling in between is left
    /// alone. Ancestors must support autoscroll requests; inset-only keyboard
    /// avoidance additionally requires the ancestor to use the fully visible
    /// viewport for its scrolling bounds and scroll range. Stock GPUI's List
    /// uses layout bounds and does not avoid inset-only occlusion.
    ///
    /// A single-line input asks for all of itself. A taller one asks for the
    /// line with the caret, or its top part when it has no caret.
    fn request_reveal(
        &self,
        input_bounds: Bounds<Pixels>,
        cursor_infos: &[CursorRenderInfo],
        _cursor_scroll_offset: Point<Pixels>,
        line_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        /// Room left around the request for the field's padding and border.
        const REVEAL_MARGIN: Pixels = px(8.);
        /// How much of a caretless multi-line input is revealed.
        const REVEAL_MAX_HEIGHT: Pixels = px(120.);

        let focused = self.state.read(cx).focus_handle.is_focused(window);
        let viewport = window.fully_visible_bounds();
        let reveal = self.state.update(cx, |state, _| {
            let target = focused.then_some(viewport);
            let changed = state.revealed_viewport != target;
            state.revealed_viewport = target;
            focused && changed
        });
        if !reveal || input_bounds.size.height <= px(0.) {
            return;
        }

        let (top, height) = if !self.state.read(cx).is_multi_line() {
            (input_bounds.top(), input_bounds.size.height)
        } else if let Some(caret) = cursor_infos.iter().find(|info| info.is_active) {
            let top = caret
                .bounds
                .top()
                .clamp(input_bounds.top(), input_bounds.bottom());
            (top, line_height.min(input_bounds.bottom() - top))
        } else {
            (
                input_bounds.top(),
                input_bounds.size.height.min(REVEAL_MAX_HEIGHT),
            )
        };
        let request = Bounds::new(
            point(input_bounds.left(), top),
            size(input_bounds.size.width, height),
        );
        window.request_autoscroll(request.dilate(REVEAL_MARGIN));
    }

    fn prepaint_tokens(
        &self,
        layout: &LastLayout,
        bounds: Bounds<Pixels>,
        mut measured: std::collections::HashMap<usize, (AnyElement, Size<Pixels>)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let state = self.state.read(cx);
        if !state.tokens_visible() {
            let mut exit = self.state.update(cx, |state, _| {
                state.token_bounds.clear();
                state.reconcile_token_hover()
            });
            while let Some((listener, event)) = exit {
                listener(&event, window, cx);
                exit = self
                    .state
                    .update(cx, |state, _| state.reconcile_token_hover());
            }
            return vec![];
        }
        let width = state
            .token_layout_cache
            .as_ref()
            .and_then(|c| c.key.as_ref())
            .map_or(bounds.size.width, |k| k.2);
        let mut placements = Vec::new();
        for (ix, (&row, (top, _))) in layout
            .visible_buffer_lines
            .iter()
            .zip(layout.row_extents())
            .enumerate()
        {
            let start = state.text.line_start_offset(row);
            let end = state.text.line_end_offset(row);
            let spans = state.token_spans();
            let first = spans.partition_point(|s| s.range().end <= start);
            for span in spans[first..].iter().take_while(|s| s.range().start < end) {
                if let Some(position) =
                    layout.lines[ix].position_for_index(span.range().start - start, layout, false)
                {
                    placements.push((
                        state.token_context(span, layout.line_height, width),
                        bounds.origin + position + point(layout.text_origin_x, top),
                    ));
                }
            }
        }
        let mut out = Vec::new();
        let mut token_bounds = std::collections::HashMap::new();
        for (token, origin) in placements {
            let (mut element, element_size) = match measured.remove(&token.range().start) {
                Some(found) => found,
                None => {
                    let mut element = self.token_element(&token, window, cx);
                    let element_size = element.layout_as_root(
                        size(
                            gpui::AvailableSpace::MaxContent,
                            gpui::AvailableSpace::Definite(layout.line_height),
                        ),
                        window,
                        cx,
                    );
                    (element, element_size)
                }
            };
            element.prepaint_at(origin, window, cx);
            token_bounds.insert(token.range().start, Bounds::new(origin, element_size));
            out.push(element);
        }
        let mut exit = self.state.update(cx, |state, _| {
            state.token_bounds = token_bounds;
            state.reconcile_token_hover()
        });
        while let Some((listener, event)) = exit {
            listener(&event, window, cx);
            exit = self
                .state
                .update(cx, |state, _| state.reconcile_token_hover());
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_lines(
        state: &InputBaseState<M>,
        display_text: &Rope,
        last_layout: &LastLayout,
        shaped_display_rows: Range<usize>,
        text_window: Option<&Range<Pixels>>,
        font_size: Pixels,
        runs: &[TextRun],
        bg_segments: &[(Range<usize>, Hsla)],
        whitespace_indicators: Option<WhitespaceIndicators>,
        window: &mut Window,
        cx: &App,
    ) -> Vec<LineLayout> {
        let is_single_line = state.is_single_line();
        if state.tokens_visible() {
            return Self::layout_token_lines(state, last_layout, font_size, runs, window);
        }

        let tab_stop = tab_stop_width(
            window.text_system(),
            &window.text_style().font(),
            font_size,
            state.mode.tab_size().tab_size,
        );

        if is_single_line {
            let text: SharedString = display_text.to_string().into();
            let aligned_runs = align_runs_to_char_boundaries(&text, runs);
            let line_runs = aligned_runs.as_deref().unwrap_or(runs);
            // A mask's placeholder is the pattern to fill in, so it is not shortened.
            let mut shaped_line = if state.text.len() == 0
                && state.mask_pattern.placeholder().as_deref() != Some(text.as_ref())
            {
                shape_placeholder_line(text, last_layout.text_width, font_size, line_runs, window)
            } else {
                window
                    .text_system()
                    .shape_line(text, font_size, line_runs, None)
            };
            expand_tabs(&mut shaped_line, tab_stop);

            let line_layout = LineLayout::new()
                .lines(smallvec::smallvec![shaped_line])
                .with_background(has_background(line_runs))
                .with_whitespaces(whitespace_indicators);
            return vec![line_layout];
        }

        // Empty to use placeholder, the placeholder is not in the wrapper map.
        if state.text.len() == 0 {
            let placeholder_text = display_text.to_string();
            let mut placeholder_lines = SmallVec::new();
            let mut line_has_background = false;

            for (line, line_runs) in placeholder_line_runs(&placeholder_text, runs) {
                let shaped_line = shape_placeholder_line(
                    line.to_string().into(),
                    last_layout.text_width,
                    font_size,
                    &line_runs,
                    window,
                );
                line_has_background |= has_background(&line_runs);
                placeholder_lines.push(shaped_line);
            }

            // Keep placeholder lines in a single layout to stay parallel with visible_* metadata.
            let line_layout = LineLayout::new()
                .lines(placeholder_lines)
                .with_background(line_has_background)
                .with_whitespaces(whitespace_indicators);
            return vec![line_layout];
        }

        use crate::input::display_map::InlineFragment;

        let mut lines = Vec::with_capacity(last_layout.visible_buffer_lines.len());
        // run_offset tracks position in the runs vec coordinate space (only visible line bytes).
        // This is separate from the visible_text offset because runs from highlight_lines
        // only cover visible (non-folded) lines.
        let mut run_offset = 0;
        let run_index = RunIndex::new(runs);
        let (inlays, color_provider) = M::inlay_hints(state);
        let inlay_style = window.text_style();

        for (vi, &buffer_line) in last_layout.visible_buffer_lines.iter().enumerate() {
            // Shape only the visible window of a long monospace line. Lines carrying inlay
            // hints take the regular path, which places the hints between fragments.
            let has_inlays = !inlays.is_empty() && {
                let start = display_text.line_start_offset(buffer_line);
                let end = start
                    + state
                        .display_map
                        .line(buffer_line)
                        .map_or(0, |line| line.len());
                let ix = inlays.partition_point(|inlay| inlay.offset < start);
                inlays.get(ix).is_some_and(|inlay| inlay.offset <= end)
            };
            if let Some(visible) = text_window
                && !has_inlays
                && let Some(line) = Self::layout_windowed_line(
                    state,
                    display_text,
                    last_layout,
                    WindowedLine {
                        visible_index: vi,
                        buffer_line,
                        visible,
                        run_offset,
                    },
                    &run_index,
                    font_size,
                    bg_segments,
                    whitespace_indicators.clone(),
                    window,
                )
            {
                // +1 for the `\n`
                run_offset += line.len() + 1;
                lines.push(line);
                continue;
            }
            let line_text: String = display_text.slice_line(buffer_line).into();
            let line_item = state
                .display_map
                .line(buffer_line)
                .expect("line should exists in wrapper");

            debug_assert_eq!(line_item.len(), line_text.len());

            let mut wrapped_lines: SmallVec<[InputLine; 1]> = SmallVec::with_capacity(1);
            let mut line_has_background = false;
            // One logical line can wrap into far more rows than the viewport shows. Rows away
            // from it keep their length unshaped, so offsets and row positions stay exact. The
            // first row is always shaped: continuation rows are indented by its glyphs.
            let first_display_row = state
                .display_map
                .buffer_line_to_display_row_range(buffer_line)
                .map(|rows| rows.start);
            let mut shape = |range: &Range<usize>, window: &mut Window| {
                let line_runs = run_index.runs_for_range(run_offset, range);
                let line_runs = if bg_segments.is_empty() {
                    line_runs
                } else {
                    split_runs_by_bg_segments(
                        last_layout.visible_line_byte_offsets[vi] + (range.start),
                        &line_runs,
                        bg_segments,
                    )
                };

                let sub_line: SharedString = line_text[range.clone()].to_string().into();
                let line_runs =
                    align_runs_to_char_boundaries(&sub_line, &line_runs).unwrap_or(line_runs);
                let mut shaped_line = window
                    .text_system()
                    .shape_line(sub_line, font_size, &line_runs, None);
                expand_tabs(&mut shaped_line, tab_stop);

                line_has_background |= has_background(&line_runs);
                shaped_line
            };
            let line_start = display_text.line_start_offset(buffer_line);

            for (row, range) in line_item.wrapped_lines.iter().enumerate() {
                let near_viewport = row == 0
                    || first_display_row
                        .is_none_or(|first| shaped_display_rows.contains(&(first + row)));
                if !near_viewport {
                    wrapped_lines.push(InputLine::unshaped(range.len()));
                    continue;
                }

                // An inlay at a soft wrap boundary starts the next row.
                let is_last = row + 1 == line_item.wrapped_lines.len();
                let row_end = line_start + range.end + usize::from(is_last);
                let from = inlays.partition_point(|inlay| inlay.offset < line_start + range.start);
                let to = inlays.partition_point(|inlay| inlay.offset < row_end);
                if from == to {
                    wrapped_lines.push(InputLine::from(shape(range, window)));
                    continue;
                }

                let mut fragments = Vec::with_capacity((to - from) * 2 + 1);
                let mut x = px(0.);
                let mut start = range.start;
                // The row's text is cut at each inlay, up to the end of the row.
                let stops = inlays[from..to]
                    .iter()
                    .map(|inlay| (inlay.offset - line_start, Some(inlay)))
                    .chain([(range.end, None)]);
                for (at, inlay) in stops {
                    if start < at {
                        let text = shape(&(start..at), window);
                        let width = text.width;
                        fragments.push(InlineFragment {
                            range: start - range.start..at - range.start,
                            x,
                            width,
                            text: Some(text),
                            caret_before: false,
                            cells: None,
                        });
                        x += width;
                        start = at;
                    }
                    let Some(inlay) = inlay else {
                        continue;
                    };
                    let color = color_provider
                        .as_ref()
                        .and_then(|provider| provider.inlay_hint_color(&inlay.hint, cx))
                        .unwrap_or(state.editor_style.muted_foreground);
                    let run = TextRun {
                        color: if state.disabled {
                            color.opacity(0.5)
                        } else {
                            color
                        },
                        ..inlay_style.to_run(inlay.label.len())
                    };
                    let label = window.text_system().shape_line(
                        inlay.label.clone(),
                        font_size,
                        &[run],
                        None,
                    );
                    let width = label.width;
                    fragments.push(InlineFragment {
                        range: at - range.start..at - range.start,
                        x,
                        width,
                        text: Some(label),
                        caret_before: inlay.caret_before,
                        cells: None,
                    });
                    x += width;
                }
                let row_text: SharedString = line_text[range.clone()].to_string().into();
                wrapped_lines.push(InputLine::inline(row_text, fragments));
            }

            // Use the first visual line's indentation width for continuation lines.
            let wrap_indent = if line_item.indent > 0 && wrapped_lines.len() > 1 {
                let indent_byte_len = line_text
                    .char_indices()
                    .nth(line_item.indent as usize)
                    .map(|(ix, _)| ix)
                    .unwrap_or(line_text.len());
                // The indent ends after its last character, before any hint at the next one.
                let last_char = line_text[..indent_byte_len]
                    .char_indices()
                    .next_back()
                    .map_or(0, |(ix, _)| ix);
                wrapped_lines[0]
                    .x_range_for_chars(last_char..indent_byte_len)
                    .1
            } else {
                px(0.)
            };

            let line_layout = LineLayout::new()
                .inline_lines(wrapped_lines)
                .wrap_indent(wrap_indent)
                .with_background(line_has_background)
                .with_whitespaces(whitespace_indicators.clone());
            lines.push(line_layout);

            // +1 for the `\n`
            run_offset += line_text.len() + 1;
        }

        lines
    }

    /// Lay out a long line whose characters are all one monospace cell by shaping
    /// only the columns around the visible text x range. Returns `None` (full shaping) for short,
    /// wrapped, or ineligible lines.
    #[allow(clippy::too_many_arguments)]
    fn layout_windowed_line(
        state: &InputBaseState<M>,
        display_text: &Rope,
        last_layout: &LastLayout,
        line: WindowedLine<'_>,
        run_index: &RunIndex<'_>,
        font_size: Pixels,
        bg_segments: &[(Range<usize>, Hsla)],
        whitespace_indicators: Option<WhitespaceIndicators>,
        window: &mut Window,
    ) -> Option<LineLayout> {
        let slice = display_text.slice_line(line.buffer_line);
        if slice.len() < WINDOWED_LINE_MIN_BYTES {
            return None;
        }
        let line_item = state.display_map.line(line.buffer_line)?;
        if line_item.wrapped_lines.len() != 1 {
            return None;
        }
        let cells = state.long_lines.borrow_mut().index(
            line.buffer_line,
            slice,
            state.document_revision,
            window,
        )?;
        let advance = cells.x_for_column(1);
        let columns = window_columns(line.visible, advance, cells.columns());
        let range = cells.byte_for_column(columns.start)..cells.byte_for_column(columns.end);

        let line_runs = run_index.runs_for_range(line.run_offset, &range);
        let line_runs = if bg_segments.is_empty() {
            line_runs
        } else {
            split_runs_by_bg_segments(
                last_layout.visible_line_byte_offsets[line.visible_index] + range.start,
                &line_runs,
                bg_segments,
            )
        };
        let sub_line: SharedString = cells.text()[range.clone()].to_string().into();
        let line_runs = align_runs_to_char_boundaries(&sub_line, &line_runs).unwrap_or(line_runs);
        let shaped = window
            .text_system()
            .shape_line(sub_line, font_size, &line_runs, None);
        if !state.long_lines.borrow_mut().check_window(
            line.buffer_line,
            &cells,
            range.clone(),
            &shaped,
        ) {
            return None;
        }
        let has_background = has_background(&line_runs);
        Some(
            LineLayout::new()
                .inline_lines(smallvec::smallvec![InputLine::windowed(
                    cells, range, shaped
                )])
                .with_background(has_background)
                .with_whitespaces(whitespace_indicators),
        )
    }

    /// The text x range visible at horizontal scroll offset `scroll_x`, when
    /// long lines may be shaped one window at a time.
    fn text_window(
        state: &InputBaseState<M>,
        scroll_x: Pixels,
        text_width: Pixels,
        window: &Window,
    ) -> Option<Range<Pixels>> {
        let eligible = state.is_multi_line()
            && !state.soft_wrap
            && !state.masked
            && !state.tokens_visible()
            && state.text_align == TextAlign::Left
            && state.text.len() > 0;
        (eligible && state.long_lines.borrow_mut().advance(window).is_some())
            .then(|| -scroll_x..(-scroll_x + text_width.max(px(0.))))
    }

    /// First usize is the offset of skipped.
    fn highlight_lines(
        &mut self,
        visible_buffer_lines: &[usize],
        _visible_top: Pixels,
        visible_byte_range: Range<usize>,
        cx: &mut App,
    ) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
        let state = self.state.read(cx);
        let text = &state.text;
        let is_multi_line = state.is_multi_line();

        let (highlighter, diagnostics) = match &state.mode {
            LayoutMode::CodeEditor {
                highlighter,
                diagnostics,
                ..
            } => (highlighter.borrow(), diagnostics),
            _ => {
                // The words misspelled, under every decoration the app set.
                let style = diagnostic_highlight_style(
                    DiagnosticSeverity::Error,
                    &[],
                    state.editor_style.diagnostics,
                );
                let misspelled: Vec<_> = (state.misspellings_shown(cx).into_iter())
                    .map(|range| crate::input::TextDecoration::new(range, style))
                    .collect();
                return (!state.masked)
                    .then(|| {
                        compose_decoration_collections(
                            Vec::new(),
                            (state.extras.decoration_layers().into_iter())
                                .chain(std::iter::once(&misspelled[..])),
                            visible_byte_range,
                        )
                    })
                    .flatten();
            }
        };

        let diagnostic_styles = diagnostic_highlights(
            diagnostics.range(visible_byte_range.clone()),
            state.editor_style.diagnostics,
        );

        // Range semantic tokens, resolved from the LSP provider's cached
        // result through the active highlight theme so it shares the same
        // colour vocabulary as the tree-sitter path. Empty Vec when no
        // provider is set, so composition leaves the syntax styles unchanged.
        let custom_styles = state.extras.semantic_token_styles(
            text,
            &visible_byte_range,
            state.editor_style.highlight_styles.as_ref(),
        );

        // hover definition style
        let hover_style = M::hover_definition_style(state, cx);

        let has_bracket_pair_colors = !state.masked && state.has_bracket_pair_colors();

        let decoration_layers = if state.masked {
            Vec::new()
        } else {
            state.extras.decoration_layers()
        };

        let highlighter = highlighter.as_deref();
        if highlighter.is_none()
            && diagnostic_styles.is_empty()
            && custom_styles.is_empty()
            && hover_style.is_none()
            && !has_bracket_pair_colors
            && !decoration_layers.iter().any(|layer| {
                layer.iter().any(|decoration| {
                    decoration.range.start.max(visible_byte_range.start)
                        < decoration.range.end.min(visible_byte_range.end)
                })
            })
        {
            return None;
        }

        let mut styles = Vec::with_capacity(if highlighter.is_some() {
            visible_buffer_lines.len()
        } else {
            1
        });
        // Byte ranges of the flushed line groups; the composed styles are
        // clipped to these at the end so the resulting runs cover exactly the
        // visible (non-folded) lines' bytes.
        let mut group_ranges: Vec<Range<usize>> = Vec::new();
        // Subset of `group_ranges` excluding lines longer than `MAX_HIGHLIGHT_LINE_LENGTH`,
        // matching syntax highlighting's long-line guard.
        let mut bracket_ranges: Vec<Range<usize>> = Vec::new();

        // Helper to flush a contiguous range of lines. These ranges are disjoint,
        // so appending avoids repeatedly cloning and recombining prior styles.
        let mut flush_range =
            |start_line: usize, end_line: usize, skip: bool, styles: &mut Vec<_>| {
                let byte_start = text.line_start_offset(start_line);
                let byte_end = if is_multi_line {
                    // +1 for `\n`
                    text.line_start_offset(end_line + 1)
                } else {
                    text.line_end_offset(end_line)
                };
                match highlighter {
                    Some(highlighter) if !skip => {
                        styles.extend(highlighter.styles(
                            &(byte_start..byte_end),
                            state.editor_style.highlight_styles.as_ref(),
                        ));
                    }
                    _ => {
                        styles.push((byte_start..byte_end, HighlightStyle::default()));
                    }
                }

                group_ranges.push(byte_start..byte_end);
                if has_bracket_pair_colors && !skip {
                    bracket_ranges.push(byte_start..byte_end);
                }
            };

        // Group contiguous visible lines into ranges and call styles() once per range
        let mut visible_iter = visible_buffer_lines.iter().peekable();
        let mut range_start: Option<usize> = None;

        while let Some(&line) = visible_iter.next() {
            // Check if this line is too long for highlighting
            if (highlighter.is_some() || has_bracket_pair_colors)
                && text.slice_line(line).len() > MAX_HIGHLIGHT_LINE_LENGTH
            {
                // Flush any accumulated range first
                if let Some(start) = range_start.take() {
                    flush_range(start, line - 1, false, &mut styles);
                }

                flush_range(line, line, true, &mut styles);
                continue;
            }

            range_start.get_or_insert(line);

            // Check if next line is contiguous, if so keep accumulating
            if visible_iter
                .peek()
                .map(|&&next| next == line + 1)
                .unwrap_or(false)
            {
                continue;
            }

            // Flush the contiguous range
            let start_line = range_start.take().unwrap();
            flush_range(start_line, line, false, &mut styles);
        }

        // hover definition style
        let has_hover_style = hover_style.is_some();
        if let Some(hover_style) = hover_style {
            styles.push(hover_style);
        }

        let bracket_pair_styles = if has_bracket_pair_colors && !bracket_ranges.is_empty() {
            state.bracket_pair_highlight_styles(&bracket_ranges)
        } else {
            Vec::new()
        };

        if highlighter.is_none()
            && diagnostic_styles.is_empty()
            && custom_styles.is_empty()
            && !has_hover_style
            && bracket_pair_styles.is_empty()
            && decoration_layers.is_empty()
        {
            return None;
        }

        // Compose syntax (or default), semantic, bracket pair, application, then diagnostic styles.
        if highlighter.is_some() || has_hover_style || !custom_styles.is_empty() {
            styles = combine_highlights(styles, custom_styles);
        }
        if !bracket_pair_styles.is_empty() {
            styles = combine_highlights(styles, bracket_pair_styles);
        }
        if !decoration_layers.is_empty() {
            styles = compose_decoration_collections(styles, decoration_layers, visible_byte_range)
                .unwrap_or_default();
        }
        if !diagnostic_styles.is_empty() {
            styles = combine_highlights(styles, diagnostic_styles);
        }

        // Some sources reach outside the flushed groups — a diagnostic
        // straddling the viewport edge, or any range inside a folded region —
        // which would inject extra bytes into the runs coordinate space and
        // shift every later run boundary (see `layout_lines`). Clip the
        // composed styles back to the groups.
        styles = clip_styles_to_ranges(styles, &group_ranges);

        Some(styles)
    }
}

/// Layout data for a single caret, produced by [`TextElement::layout_cursors`].
#[derive(Clone, Debug)]
struct CursorRenderInfo {
    bounds: Bounds<Pixels>,
    is_active: bool,
}

pub(super) struct PrepaintState {
    /// The lines of entire lines.
    last_layout: LastLayout,
    token_elements: Vec<AnyElement>,
    /// The lines only contains the visible lines in the viewport, based on `visible_range`.
    ///
    /// Each is the shaped number and the count of soft wrapped rows it spans.
    line_numbers: Option<Vec<(ShapedLine, usize)>>,
    line_number_baseline_offset: Pixels,
    /// Caret bounds for every selection, active flagged.
    cursor_infos: Vec<CursorRenderInfo>,
    #[allow(dead_code)]
    cursor_scroll_offset: Point<Pixels>,
    /// row index (zero based), no wrap, same line as the cursor.
    current_row: Option<usize>,
    active_row: Option<usize>,
    selection_paths: Vec<Path>,
    hover_highlight_path: Option<Path>,
    search_match_paths: Vec<(Path, bool)>,
    bracket_matches: Vec<PaintQuad>,
    document_color_paths: Vec<(Path, Hsla)>,
    range_decoration_fills: Vec<(Path, Hsla)>,
    range_decoration_frames: Vec<(Path, Hsla)>,
    gutter_decorations: Vec<PaintQuad>,
    hover_definition_hitbox: Option<Hitbox>,
    indent_guides_path: Option<crate::input::indent::IndentGuidePaths>,
    /// The whole input, for deciding whether a long press started in it.
    hitbox: Hitbox,
    bounds: Bounds<Pixels>,
    /// Fold icon layout data
    fold_icon_layout: FoldIconLayout,
    folded_lines: FoldedLines,
    /// Line decoration layout data
    line_decoration_layout: LineDecorationLayout,
    /// (top, height, color) of the spacer rows that have a background, top
    /// relative to the content origin.
    spacer_backgrounds: Vec<(Pixels, Pixels, Hsla)>,
    // Inline completion rendering data
    /// Shaped ghost lines to paint after cursor row (completion lines 2+)
    ghost_lines: Vec<ShapedLine>,
    /// First line of inline completion (painted after cursor on same line)
    ghost_first_line: Option<ShapedLine>,
    ghost_lines_height: Pixels,
}

impl PrepaintState {
    /// Returns all cursor infos (already resolved into screen-space window coordinates).
    fn cursor_infos_with_scroll(&self) -> Vec<CursorRenderInfo> {
        self.cursor_infos.clone()
    }
}

/// Align a caret to whole device pixels.
///
/// Text positions are fractional, and a one-pixel caret at a fractional x is
/// spread over two device pixels by antialiasing, which draws it faint and
/// thin. Rounding its edges to the device grid keeps every caret crisp.
fn snap_caret_to_device_pixels(bounds: Bounds<Pixels>, scale_factor: f32) -> Bounds<Pixels> {
    let x = (bounds.origin.x * scale_factor).round() / scale_factor;
    let width = (bounds.size.width * scale_factor).round().max(px(1.)) / scale_factor;
    Bounds::new(point(x, bounds.origin.y), size(width, bounds.size.height))
}

/// What the first line of an inline completion covers after the caret, in the row at `top`.
fn ghost_first_line_bounds(
    first_line: &ShapedLine,
    caret: Bounds<Pixels>,
    top: Pixels,
    line_height: Pixels,
) -> Bounds<Pixels> {
    Bounds::new(
        point(caret.right(), top),
        size(first_line.width + px(4.), line_height),
    )
}

/// A debug function to print points as SVG path.
#[allow(unused)]
fn print_points_as_svg_path(
    line_corners: &Vec<gpui::Corners<Pixels>>,
    points: &Vec<Point<Pixels>>,
) {
    for corners in line_corners {
        println!(
            "tl: ({}, {}), tr: ({}, {}), bl: ({}, {}), br: ({}, {})",
            corners.top_left.as_f32() as i32,
            corners.top_left.as_f32() as i32,
            corners.top_right.as_f32() as i32,
            corners.top_right.as_f32() as i32,
            corners.bottom_left.as_f32() as i32,
            corners.bottom_left.as_f32() as i32,
            corners.bottom_right.as_f32() as i32,
            corners.bottom_right.as_f32() as i32,
        );
    }

    if points.len() > 0 {
        println!(
            "M{},{}",
            points[0].x.as_f32() as i32,
            points[0].y.as_f32() as i32
        );
        for p in points.iter().skip(1) {
            println!("L{},{}", p.x.as_f32() as i32, p.y.as_f32() as i32);
        }
    }
}

fn frame_outline_points(corners: &[Corners<Point<Pixels>>]) -> Vec<Point<Pixels>> {
    let rects = corners
        .iter()
        .map(|corners| (corners.top_left, corners.bottom_right))
        .collect::<Vec<_>>();
    let mut points = Vec::with_capacity(rects.len() * 4);
    let first = rects[0];
    let last = rects[rects.len() - 1];
    points.push(first.0);
    points.push(point(first.1.x, first.0.y));
    for pair in rects.windows(2) {
        let current = pair[0];
        let next = pair[1];
        points.push(current.1);
        points.push(point(next.1.x, current.1.y));
        points.push(point(next.1.x, next.1.y));
    }
    if points.last() != Some(&last.1) {
        points.push(last.1);
    }
    points.push(point(last.0.x, last.1.y));
    for pair in rects.windows(2).rev() {
        let current = pair[1];
        let next = pair[0];
        points.push(point(current.0.x, current.0.y));
        points.push(point(next.0.x, current.0.y));
        points.push(point(next.0.x, next.0.y));
    }
    if points.last() != points.first() {
        points.push(points[0]);
    }
    points
}

fn pad_frame_corners(
    corners: &[Corners<Point<Pixels>>],
    horizontal_padding: Pixels,
) -> Vec<Corners<Point<Pixels>>> {
    corners
        .iter()
        .map(|corners| Corners {
            top_left: point(corners.top_left.x - horizontal_padding, corners.top_left.y),
            top_right: point(
                corners.top_right.x + horizontal_padding,
                corners.top_right.y,
            ),
            bottom_left: point(
                corners.bottom_left.x - horizontal_padding,
                corners.bottom_left.y,
            ),
            bottom_right: point(
                corners.bottom_right.x + horizontal_padding,
                corners.bottom_right.y,
            ),
        })
        .collect()
}

fn snap_frame_outline(
    points: &[Point<Pixels>],
    stroke_width: Pixels,
    scale_factor: f32,
) -> (Pixels, Vec<Point<Pixels>>) {
    let physical_width = ((stroke_width.as_f32() * scale_factor).abs() - 0.5)
        .ceil()
        .max(1.);
    let stroke_width = px(physical_width / scale_factor);
    let center_offset = if physical_width % 2. == 0. { 0. } else { 0.5 };
    let snap = |value: Pixels| {
        px(
            ((value.as_f32() * scale_factor - center_offset).round() + center_offset)
                / scale_factor,
        )
    };
    (
        stroke_width,
        points
            .iter()
            .map(|point| point.map(snap))
            .collect::<Vec<_>>(),
    )
}

/// Keep the sides of a frame partly in view inside `content_mask`.
///
/// A frame wholly beside it has no points: its two sides would meet at the edge
/// and paint a line there.
fn clamp_frame_to_content_mask(
    points: Vec<Point<Pixels>>,
    stroke_width: Pixels,
    content_mask: Bounds<Pixels>,
) -> Vec<Point<Pixels>> {
    if points.iter().all(|p| p.x <= content_mask.left())
        || points.iter().all(|p| p.x >= content_mask.right())
    {
        return Vec::new();
    }

    let half_width = stroke_width / 2.;
    let min_x = content_mask.left() + half_width;
    let max_x = (content_mask.right() - half_width).max(min_x);
    points
        .into_iter()
        .map(|p| point(p.x.max(min_x).min(max_x), p.y))
        .collect()
}

impl<M: InputModeKind, R: EditorLineNumberRenderer> Element for TextElement<M, R> {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // A new font re-wraps the text at the same width: an auto-growing
        // field takes the new row count now, before its height is laid out,
        // rather than from a later frame (a notify raised during paint is
        // dropped with the frame's dirty flags).
        if self.state.read(cx).mode.is_auto_grow() {
            let style = window.text_style();
            let font = style.font();
            let text_size = style.font_size.to_pixels(window.rem_size());
            self.state.update(cx, |state, cx| {
                let rows = state.display_map.wrap_row_count();
                state.display_map.set_font(font, text_size, cx);
                if state.display_map.wrap_row_count() != rows {
                    state.mode.update_auto_grow(&state.display_map);
                }
            });
        }

        let state = self.state.read(cx);
        let line_height = window.line_height();
        let measure_rows = state.mode.is_auto_grow();

        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if state.is_multi_line() {
            style.flex_grow = 1.0;
            style.size.height = relative(1.).into();
            // The current rows may be for another width, or more than the box
            // can hold. Only the configured minimum can constrain the height
            // measured below.
            let rows = if measure_rows {
                state.mode.min_rows()
            } else {
                state.mode.max_rows().min(state.mode.rows())
            };
            // Round up to a whole device pixel: taffy snaps lengths to the
            // nearest device pixel, which at fractional scales (e.g. 5/3)
            // would make the box shorter than its rows.
            style.min_size.height =
                ceil_to_device_pixel(rows * line_height, window.scale_factor()).into();
        } else {
            // For single-line inputs, the minimum height should be the line height
            style.size.height = line_height.into();
        };

        if !measure_rows {
            return (window.request_layout(style, [], cx), ());
        }
        // Auto grow: a plain node learns its wrap width only in prepaint, a frame
        // late, so rows are measured here. Layout offers several widths a frame, so
        // this only counts rows; prepaint wraps the text at the last width.
        let field = self.state.clone();
        let scale_factor = window.scale_factor();
        let layout_id = window.request_measured_layout(
            style,
            move |known_dimensions, available_space, _, cx| {
                let width = known_dimensions.width.or(match available_space.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let rows = field.update(cx, |state, cx| {
                    let Some(width) = width else {
                        return state.mode.rows();
                    };
                    state.display_map.ensure_text_prepared(&state.text, cx);
                    // No gutter in auto grow; only a left scrollbar's
                    // clearance comes off the width, as in prepaint.
                    let (_, _, reserved) = Self::text_columns(state, px(0.), width, cx);
                    let max_rows = state.mode.max_rows();
                    Self::wrap_width(state, width - reserved)
                        .map_or(state.display_map.wrap_row_count(), |wrap_width| {
                            state.display_map.rows_at(wrap_width, max_rows, cx)
                        })
                        .max(state.mode.min_rows())
                        .min(max_rows)
                });
                size(
                    width.unwrap_or_default(),
                    ceil_to_device_pixel(rows * line_height, scale_factor),
                )
            },
        );
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let style = window.text_style();
        let font = style.font();
        let text_size = style.font_size.to_pixels(window.rem_size());
        // Past the end of a line there are no glyphs to hit-test against, so a pointer
        // out there is measured in spaces instead.
        let space_width = {
            let font_id = window.text_system().resolve_font(&font);
            window.text_system().layout_width(font_id, text_size, ' ')
        };

        // Text stretched past an end is drawn that far from where it scrolled
        // to, inside the frame that clips it, and springs back over the next
        // frames. Scrolling and everything measured from it stay exact.
        let mut stretch = self.state.update(cx, |state, cx| {
            // This leaves no line waiting in an auto grow field, which took the font in
            // `request_layout`, nor in a single line, which doesn't wrap.
            state.display_map.begin_font(font, text_size, cx);
            let tab_size = state.mode.tab_size().tab_size;
            state.display_map.set_tab_size(tab_size, cx);
            state.sync_font_spans(cx);
            state.display_map.ensure_text_prepared(&state.text, cx);
            M::sync_inlay_hint_widths(state, window, cx);
            state.sync_bracket_matches(window, cx);
            state.sync_bracket_pair_colors(cx);
            M::sync_document_highlights(state, window, cx);
            state.release_interrupted_scroll();
            if cx.reduce_motion() {
                state.overscroll.reset();
            } else if state.overscroll.step(cx.background_executor().now()) {
                window.request_animation_frame();
            }
            state.overscroll.offset()
        });

        let state = self.state.read(cx);
        let text = state.text.clone();
        let is_empty = text.len() == 0;
        let mut placeholder = self.placeholder.clone();
        // A single line cannot be shaped with line breaks. Each becomes one space,
        // as in pasted text.
        if is_empty && state.is_single_line() && placeholder.contains(['\r', '\n']) {
            let text = placeholder.replace("\r\n", " ");
            placeholder = text.replace(['\r', '\n'], " ").into();
        }

        let text_style = window.text_style();
        let disabled = state.disabled;
        let dim = |color: Hsla| if disabled { color.opacity(0.5) } else { color };
        let fg = dim(text_style.color);
        let (display_text, text_color) = if is_empty {
            (
                &Rope::from(placeholder.as_str()),
                dim(state.editor_style.muted_foreground),
            )
        } else if state.masked {
            (
                &Rope::from(MASK_CHAR.to_string().repeat(text.chars().count())),
                fg,
            )
        } else {
            (&text, fg)
        };

        // Wrapping and pointer mapping must share the gutter geometry used for painting.
        let (line_number_width, gutter_gap) =
            self.layout_line_numbers(&state, &text, &text_style, window);
        let line_number_baseline_offset = if state.mode.line_number() {
            self.line_number_renderer
                .resolve_line_number_baseline_offset(&text_style, window)
        } else {
            px(0.)
        };

        let gutter_side = state.gutter_side;
        let (text_origin_x, gutter_origin_x, reserved_width) =
            Self::text_columns(&state, line_number_width, bounds.size.width, cx);
        let text_width = bounds.size.width - reserved_width;

        let mut bounds = bounds;
        let wrap_width = Self::wrap_width(&state, text_width);

        let wrapping_indent = state.wrapping_indent;
        let wrap_width_changed = state
            .last_layout
            .as_ref()
            .map(|l| l.wrap_width != wrap_width)
            .unwrap_or(true);

        let wrapping_indent_changed = state
            .last_layout
            .as_ref()
            .map(|l| l.wrapping_indent != wrapping_indent)
            .unwrap_or(true);

        let line_height = window.line_height();
        let viewport_height = bounds.size.height;
        self.state.update(cx, |state, cx| {
            state.wrap_for_frame(
                wrap_width,
                wrap_width_changed,
                line_height,
                viewport_height,
                window,
                cx,
            );
            if wrapping_indent_changed {
                state.display_map.set_wrapping_indent(wrapping_indent, cx);
            }
        });

        let token_elements = self.measure_tokens(
            (text_width - RIGHT_MARGIN).max(px(1.)),
            line_height,
            bounds.size.height,
            window,
            cx,
        );
        // Spacers move every row below them, so they are placed once the text
        // is wrapped to this width and before anything is laid out by row.
        self.ask_for_spacers(cx);
        let (mut resolved_scroll_y_f64, mut reveal_on_resize, mut resize_reveal_owned) =
            self.resolve_vertical_scroll_f64(bounds.size, line_height, window, cx);
        // A scroll can land on lines still waiting to be wrapped: wrap them before they are
        // drawn. Their new rows can bring more lines into view, or push the caret out of it, so
        // look again, a few times at most: each pass wraps every waiting line on screen.
        for _ in 0..4 {
            let state = self.state.read(cx);
            let (_, mut lines, ..) = self.calculate_visible_range(
                &state,
                line_height,
                bounds.size.height,
                resolved_scroll_y_f64,
            );
            lines.retain(|&line| state.display_map.has_stale_lines_in(line..line + 1));
            if lines.is_empty() {
                break;
            }
            self.state.update(cx, |state, cx| {
                for line in lines {
                    state.display_map.wrap_stale_lines(line..line + 1, None, cx);
                }
            });
            (resolved_scroll_y_f64, reveal_on_resize, resize_reveal_owned) =
                self.resolve_vertical_scroll_f64(bounds.size, line_height, window, cx);
        }
        let state = self.state.read(cx);

        let (
            visible_range,
            visible_buffer_lines,
            anchor_display_row,
            visible_top,
            visible_display_rows,
        ) = self.calculate_visible_range(
            &state,
            line_height,
            bounds.size.height,
            resolved_scroll_y_f64,
        );
        let spacer_rows = if state.display_map.spacer_row_count() > 0 {
            visible_buffer_lines
                .iter()
                .map(|&line| state.display_map.spacer_rows_beside(line))
                .collect()
        } else {
            Vec::new()
        };
        // The display rows of the spacers that have a background; placed once
        // the layout knows where its rows are.
        let spacer_background_rows: Vec<(Range<usize>, Hsla)> =
            match (visible_buffer_lines.first(), visible_buffer_lines.last()) {
                (Some(&first), Some(&last)) => state
                    .display_map
                    .spacer_backgrounds(first..last + 1)
                    .collect(),
                _ => Vec::new(),
            };
        let visible_start_offset = state.text.line_start_offset(visible_range.start);
        let visible_end_offset = state
            .text
            .line_end_offset(visible_range.end.saturating_sub(1));

        let highlight_styles = self.highlight_lines(
            &visible_buffer_lines,
            visible_top,
            visible_start_offset..visible_end_offset,
            cx,
        );

        let state = self.state.read(cx);

        let visible_line_byte_offsets: Vec<usize> = visible_buffer_lines
            .iter()
            .map(|&bl| state.text.line_start_offset(bl))
            .collect();

        // For password input (masked: true), convert byte offsets to masked display byte offsets so that
        // layout_match_range and position_for_index work in the correct coordinate space.
        let (visible_line_byte_offsets, visible_range_offset) = if state.masked {
            let offsets = visible_line_byte_offsets
                .iter()
                .map(|&o| masked_display_offset(&text, o))
                .collect();
            let range_offset = masked_display_offset(&text, visible_start_offset)
                ..masked_display_offset(&text, visible_end_offset);
            (offsets, range_offset)
        } else {
            (
                visible_line_byte_offsets,
                visible_start_offset..visible_end_offset,
            )
        };

        let mut last_layout = LastLayout {
            visible_range,
            visible_buffer_lines,
            visible_line_byte_offsets,
            visible_top,
            anchor_display_row,
            visible_range_offset,
            line_height,
            wrap_width,
            wrapping_indent,
            line_number_width,
            gutter_gap,
            gutter_icon_width: Self::gutter_icon_width(state, line_height),
            gutter_decorations_width: Self::gutter_decorations_width(state),
            ghost_lines: None,
            spacer_rows,
            gutter_side,
            gutter_order: state.gutter_order,
            text_origin_x,
            gutter_origin_x,
            text_width,
            space_width,
            lines: Rc::new(vec![]),
            cursor_bounds: None,
            text_align: state.text_align,
            content_width: bounds.size.width,
            masked: state.masked,
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked_run = TextRun {
            len: 0,
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(text_color),
                wavy: false,
            }),
            strikethrough: None,
        };

        let ime_marked_range = ime_marked_display_range(
            &text,
            state.ime_marked_range.as_ref().map(|m| m.start..m.end),
            state.masked,
        );

        let runs = if let (false, Some(highlight_styles)) = (is_empty, highlight_styles) {
            let mut runs = Vec::with_capacity(highlight_styles.len() + 2);

            for (range, style) in &highlight_styles {
                let mut run = text_style.clone().highlight(*style).to_run(range.len());
                if disabled {
                    run.color = run.color.opacity(0.5);
                }

                runs.extend(split_run_for_ime_underline(
                    run,
                    range.clone(),
                    ime_marked_range.clone(),
                    marked_run.underline,
                ));
            }
            runs
        } else {
            split_run_for_ime_underline(
                run,
                0..display_text.len(),
                ime_marked_range,
                marked_run.underline,
            )
            .into_vec()
        };

        let document_colors = state
            .extras
            .document_color_swatches(&text, &last_layout.visible_range);

        // Create shaped lines for whitespace indicators before layout
        let whitespace_indicators =
            Self::layout_whitespace_indicators(&state, text_size, &text_style, window, cx);

        // Rows within a screen of the viewport are shaped, so a short scroll paints shaped rows.
        let margin = visible_display_rows.len();
        let shaped_display_rows = visible_display_rows.start.saturating_sub(margin)
            ..visible_display_rows.end.saturating_add(margin);
        // Long monospace lines are shaped only around the visible x range.
        state
            .long_lines
            .borrow_mut()
            .begin_frame(&style.font(), text_size);
        let text_width = bounds.size.width - line_number_width;
        let scroll_x = state
            .deferred_scroll_offset
            .map_or_else(|| state.scroll_handle.offset().x, |offset| offset.x);
        let text_window = Self::text_window(&state, scroll_x, text_width, window);
        let mut lines = Self::layout_lines(
            &state,
            &display_text,
            &last_layout,
            shaped_display_rows.clone(),
            text_window.as_ref(),
            text_size,
            &runs,
            &document_colors,
            whitespace_indicators.clone(),
            window,
            cx,
        );
        // A text area starts each paragraph at the edge it reads from, the way
        // a native text view's natural alignment does; a field and a code
        // editor keep one alignment for the whole.
        for line in &mut lines {
            line.is_placeholder = is_empty;
            if state.is_single_line() || state.is_code_editor() {
                line.align = state.text_align;
            } else if is_empty {
                // Keep the direction of the whole placeholder even when
                // shortening drops its first strong letter.
                line.align = if unicode_bidi::get_base_direction_full(placeholder.as_ref())
                    == unicode_bidi::Direction::Rtl
                {
                    TextAlign::Right
                } else {
                    TextAlign::Left
                };
            } else {
                line.align = line.start_align();
            }
        }

        let mut longest_line_width = wrap_width.unwrap_or(px(0.));
        // 1. Masked: one line of mask characters, laid out whole.
        // 2. Single line
        // 3. Multi-line with soft wrap disabled.
        if state.masked && state.is_single_line() {
            longest_line_width = if is_empty {
                px(0.)
            } else {
                lines.first().map_or(px(0.), |line| line.longest_width)
            };
        } else if state.is_single_line() || !state.soft_wrap {
            // The longest line by byte length is only a candidate: a shorter
            // line can render wider (wide glyphs, proportional fonts). The
            // visible lines have already been shaped, so keep their widest
            // measured width as a lower bound. Caching it with the candidate
            // keeps the scroll extent stable while scrolling the line away.
            // Empty inputs lay out the placeholder, which is not scrollable content.
            let widest_laid_out_line = if is_empty {
                px(0.)
            } else {
                lines
                    .iter()
                    .map(|line| line.longest_width)
                    .max()
                    .unwrap_or(px(0.))
            };

            let longest_row = state.display_map.longest_row();
            let longest_line = state.text.slice_line(longest_row);
            let key = LongestLineKey {
                document_revision: state.document_revision,
                row: longest_row,
                len: longest_line.len(),
                font: style.font(),
                text_size,
                wrap_width,
                tab_size: state.mode.tab_size().tab_size,
            };
            let cached = state
                .longest_line_width
                .take()
                .filter(|(cached_key, _)| *cached_key == key);
            longest_line_width = match cached {
                Some((_, width)) => width.max(widest_laid_out_line),
                None if text_window.is_some()
                    && longest_line.len() >= WINDOWED_LINE_MIN_BYTES
                    && let Some(cells) = state.long_lines.borrow_mut().index(
                        longest_row,
                        longest_line,
                        state.document_revision,
                        window,
                    ) =>
                {
                    // A cell-indexed line is measured without shaping it.
                    cells.width().max(widest_laid_out_line)
                }
                None => {
                    let longest_line: SharedString = longest_line.to_string().into();
                    let tab_stop =
                        tab_stop_width(window.text_system(), &key.font, text_size, key.tab_size);
                    let shaped = window.text_system().shape_line(
                        longest_line.clone(),
                        text_size,
                        &[TextRun {
                            len: longest_line.len(),
                            font: key.font.clone(),
                            color: gpui::black(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        wrap_width,
                    );
                    expanded_width(&shaped, &longest_line, tab_stop).max(widest_laid_out_line)
                }
            };
            state
                .longest_line_width
                .set(Some((key, longest_line_width)));
        }
        if state.tokens_visible() {
            longest_line_width = if let Some(width) = wrap_width {
                width
            } else {
                state
                    .token_layout_cache
                    .as_ref()
                    .map_or(px(0.), |cache| cache.unwrapped_width)
            };
        }
        last_layout.lines = Rc::new(lines);

        let (ghost_first_line, ghost_lines) = Self::layout_inline_completion(
            state,
            &last_layout.visible_range,
            text_size,
            window,
            cx,
        );
        let ghost_line_count = ghost_lines.len();
        let ghost_lines_height = ghost_line_count as f32 * line_height;

        let display_rows = state.display_map.display_row_count();
        let empty_bottom_height = empty_bottom_height(
            state.is_code_editor(),
            state.scroll_beyond_last_line,
            bounds.size.height,
            line_height,
        );

        // Empty bottom and ghost lines both describe extra height past the
        // last content row, so take the max rather than summing — summing
        // left a band of empty space the cursor could never reach.
        let scroll_height_f64 = fit_content_height_f64(
            display_rows as f64 * f64::from(f32::from(line_height))
                + f64::from(f32::from(empty_bottom_height.max(ghost_lines_height))),
            f64::from(f32::from(bounds.size.height)),
            window.scale_factor(),
        );
        let final_scroll_y_f64 = if state.is_single_line() {
            0.0
        } else {
            clamp_vertical_scroll_offset_f64(
                resolved_scroll_y_f64,
                scroll_height_f64,
                f64::from(f32::from(bounds.size.height)),
            )
        };
        let mut scroll_size = size(
            if longest_line_width + reserved_width + RIGHT_MARGIN > bounds.size.width {
                longest_line_width + reserved_width + RIGHT_MARGIN
            } else {
                longest_line_width
            },
            px(scroll_height_f64 as f32),
        );

        // TODO: should be add some gap to right, to convenient to focus on boundary position
        if last_layout.text_align == TextAlign::Right || last_layout.text_align == TextAlign::Center
        {
            scroll_size.width = longest_line_width + reserved_width;
        }

        // `position_for_index` for example
        //
        // #### text
        //
        // Hello 世界，this is GPUI component.
        // The GPUI Component is a collection of UI components for
        // GPUI framework, including Button, Input, Checkbox, Radio,
        // Dropdown, Tab, and more...
        //
        // wrap_width: 444px, line_height: 20px
        //
        // #### lines[0]
        //
        // | index | pos              | line |
        // |-------|------------------|------|
        // | 5     | (37 px, 0.0)     | 0    |
        // | 38    | (261.7 px, 20.0) | 0    |
        // | 40    | None             | -    |
        //
        // #### lines[1]
        //
        // | index | position              | line |
        // |-------|-----------------------|------|
        // | 5     | (43.578125 px, 0.0)   | 0    |
        // | 56    | (422.21094 px, 0.0)   | 0    |
        // | 57    | (11.6328125 px, 20.0) | 1    |
        // | 114   | (429.85938 px, 20.0)  | 1    |
        // | 115   | (11.3125 px, 40.0)    | 2    |

        // Calculate the scroll offset to keep the cursor in view

        // Save the unscrolled x before layout_cursors modifies bounds.origin with scroll_offset.
        // Fold icons and their hitboxes must use this value so they stay fixed in the gutter
        // regardless of horizontal scroll position.
        let input_bounds = bounds;
        let original_x = bounds.origin.x;
        // Resolved content and viewport sizes can change during a gesture.
        // A non-scrolling input must not retain a drag that will no longer
        // receive its Ended packet through the overscroll path.
        if scroll_size.height <= input_bounds.size.height {
            self.state.update(cx, |state, _| state.overscroll.reset());
            stretch = 0.;
        }
        // Keep viewport geometry for scrollbars and hitboxes fixed; only
        // text, its carets, selections, and gutter contents are displaced.
        bounds.origin.y += px(stretch);

        let (cursor_infos, mut cursor_scroll_offset, current_row, resize_reveal_owned) = self
            .layout_cursors(
                &last_layout,
                &mut bounds,
                scroll_size,
                reveal_on_resize,
                resize_reveal_owned,
                cx,
            );
        cursor_scroll_offset.y = px(final_scroll_y_f64 as f32);
        // When following the caret scrolled past the shaped window band, lay the lines out
        // again for the final offset so this frame never paints unshaped text.
        if let Some(previous) = text_window.as_ref() {
            let visible =
                -cursor_scroll_offset.x..(-cursor_scroll_offset.x + text_width.max(px(0.)));
            let state = self.state.read(cx);
            let advance = state.long_lines.borrow_mut().advance(window);
            if let Some(advance) = advance
                && window_columns(previous, advance, usize::MAX)
                    != window_columns(&visible, advance, usize::MAX)
            {
                let mut lines = Self::layout_lines(
                    state,
                    &display_text,
                    &last_layout,
                    shaped_display_rows,
                    Some(&visible),
                    text_size,
                    &runs,
                    &document_colors,
                    whitespace_indicators,
                    window,
                    cx,
                );
                for line in &mut lines {
                    line.align = if state.is_single_line() || state.is_code_editor() {
                        state.text_align
                    } else {
                        line.start_align()
                    };
                }
                last_layout.lines = Rc::new(lines);
            }
        }
        last_layout.ghost_lines = current_row
            .filter(|_| ghost_line_count > 0)
            .map(|row| (row, ghost_lines_height));
        let active_row = {
            let state = self.state.read(cx);
            current_row.filter(|_| {
                !state.mode.is_active_line_only_when_focused()
                    || state.has_selection_focus(window, cx)
            })
        };
        // Ghost lines follow the cursor row's text, so they push down the
        // spacers below it as well as every row after it.
        let ghost_end = last_layout.ghost_lines.and_then(|(row, _)| {
            let rows = self
                .state
                .read(cx)
                .display_map
                .buffer_line_to_display_row_range(row)?;
            Some(rows.end)
        });
        let spacer_backgrounds =
            place_spacer_backgrounds(&last_layout, spacer_background_rows, ghost_end);
        // Completion/code-action menus position at the active caret.
        last_layout.cursor_bounds = cursor_infos
            .iter()
            .find(|info| info.is_active)
            .map(|info| info.bounds);

        // Stash the fresh caret geometry for caret-anchored popups. Their
        // deferred prepaint runs after this prepaint but before paint, so
        // they anchor to the current frame's caret instead of the previous
        // frame's. The rest of the layout is published at the end of prepaint.
        let caret_geometry = last_layout.cursor_bounds.map(|cursor_bounds| {
            let mut scroll_offset = point(cursor_scroll_offset.x, px(0.));
            scroll_offset.x = clamp_horizontal_scroll_offset(
                scroll_offset.x,
                scroll_size.width,
                input_bounds.size.width,
                last_layout.text_align,
            );
            let mut geometry =
                PrepaintCaretGeometry::new(cursor_bounds, line_height, input_bounds, scroll_offset);
            geometry.scroll_y_f64 = final_scroll_y_f64;
            geometry.resize_reveal_owned = resize_reveal_owned;
            geometry
        });
        self.state.update(cx, |state, _| {
            state.prepaint_caret_geometry = caret_geometry;
        });

        let search_match_paths = self.layout_search_matches(&last_layout, &mut bounds, cx);
        let selection_paths = self.layout_selections(&last_layout, &mut bounds, window, cx);
        let mut bracket_matches = self.layout_bracket_matches(&last_layout, &bounds, cx);
        // An inline completion covers the text after the caret, and would leave a
        // piece of an outline that reaches into it.
        if !bracket_matches.is_empty()
            && let Some(first_line) = &ghost_first_line
            && let Some(caret) = last_layout.cursor_bounds
            && let Some(ix) = current_row
                .and_then(|row| last_layout.visible_buffer_lines.binary_search(&row).ok())
            && let Some((top, _)) = last_layout.row_extents().nth(ix)
        {
            let covered =
                ghost_first_line_bounds(first_line, caret, bounds.origin.y + top, line_height);
            bracket_matches.retain(|outline| {
                let overlap = covered.intersect(&outline.bounds).size;
                // Rows that only touch can overlap by a rounding error.
                overlap.width <= px(0.) || overlap.height < px(1.)
            });
        }
        let hover_highlight_path = self.layout_hover_highlight(&last_layout, &mut bounds, cx);
        let document_color_paths =
            self.layout_document_colors(&document_colors, &last_layout, &bounds, cx);
        let (range_decoration_fills, range_decoration_frames) = self.layout_range_decorations(
            &last_layout,
            &bounds,
            window,
            window.content_mask().bounds,
            cx,
        );

        let state = self.state.read(cx);
        let line_numbers = if state.mode.line_number() {
            let mut line_numbers = Vec::with_capacity(last_layout.visible_buffer_lines.len());
            let mut other_line_style = text_style.clone();
            other_line_style.color = state.editor_style.muted_foreground;
            let mut current_line_style = text_style.clone();
            current_line_style.color = state.editor_style.foreground;

            // build line numbers
            for (line, &buffer_line) in last_layout
                .lines
                .iter()
                .zip(last_layout.visible_buffer_lines.iter())
            {
                let is_active = active_row == Some(buffer_line);
                let number_style = if is_active {
                    &current_line_style
                } else {
                    &other_line_style
                };

                let line_no = self.line_number_renderer.shape_line_number(
                    displayed_line_number(buffer_line + 1),
                    is_active,
                    number_style,
                    window,
                    cx,
                );
                line_numbers.push((line_no, line.wrapped_lines.len()));
            }
            Some(line_numbers)
        } else {
            None
        };

        let hover_definition_hitbox = M::hover_definition_hitbox(state, window, cx);
        let indent_guides_path =
            self.layout_indent_guides(state, &bounds, &last_layout, &text_style, window);
        state
            .editor_scrollbar_snapshot
            .set(Some(EditorScrollbarSnapshot::new(
                input_bounds,
                &last_layout,
                scroll_size,
                scroll_height_f64,
                cursor_scroll_offset,
                final_scroll_y_f64,
                state,
            )));
        let fold_icon_layout =
            self.layout_fold_icons(original_x, &bounds, &last_layout, window, cx);
        let folded_lines = self.layout_folded_lines(original_x, &bounds, &last_layout, window, cx);
        let ghost_rows = current_row.filter(|_| !ghost_lines.is_empty()).map(|row| {
            let display_map = &self.state.read(cx).display_map;
            let rows = display_map
                .buffer_line_to_display_row_range(row)
                .unwrap_or_default();
            (rows.end.saturating_sub(1), ghost_lines_height)
        });
        let gutter_decorations_x = {
            let state = self.state.read(cx);
            gutter_decorations_x(
                &last_layout,
                state.mode.is_folding(),
                state.extras.gutter_decorations_width().unwrap_or_default(),
            )
        };
        let gutter_decorations = self.layout_gutter_decorations(
            original_x + gutter_decorations_x,
            &bounds,
            &input_bounds,
            &last_layout,
            ghost_rows,
            cx,
        );
        let line_decoration_layout =
            self.layout_line_decorations(original_x, &bounds, &last_layout, cx);
        let hitbox = window.insert_hitbox(input_bounds, HitboxBehavior::Normal);
        self.request_reveal(
            input_bounds,
            &cursor_infos,
            cursor_scroll_offset,
            line_height,
            window,
            cx,
        );

        let token_elements = self.prepaint_tokens(&last_layout, bounds, token_elements, window, cx);

        // The layout is published here, at the end of prepaint, not in paint.
        // Under GPUI Fast a view drawn again from the last frame around a view
        // built again was checked before the nested view paints, so a write
        // while painting reads as a change to what it read, and it is built
        // again on the next frame, every frame this input is painted.
        let (focused, selected_range) = {
            let state = self.state.read(cx);
            (
                state.focus_handle.is_focused(window),
                *state.active_selection(),
            )
        };
        self.state.update(cx, |state, cx| {
            // What the input draws depends on where it is only through what
            // reads its caret, as an open menu does, and only a focused input
            // has one of those. Otherwise a list scrolling inputs would render
            // each of them again on every frame.
            let origin = state.last_bounds.map(|last| last.origin);
            let moved = origin != Some(bounds.origin);
            // Places inside the bounds, from window coordinates that carry
            // float error once the input has moved.
            let same_place = |a: Point<Pixels>, b: Point<Pixels>| {
                (a.x - b.x).abs() < px(0.01) && (a.y - b.y).abs() < px(0.01)
            };
            let geometry_changed = (focused && moved)
                || state.last_bounds.map(|last| last.size) != Some(bounds.size)
                || state.input_bounds.size != input_bounds.size
                || origin.is_none_or(|origin| {
                    !same_place(
                        state.input_bounds.origin - origin,
                        input_bounds.origin - bounds.origin,
                    )
                })
                || state.scroll_size != scroll_size
                || state.last_layout.as_ref().is_none_or(|layout| {
                    let caret_moved = origin.is_none_or(|origin| {
                        match (layout.cursor_bounds, last_layout.cursor_bounds) {
                            (Some(last), Some(caret)) => {
                                last.size != caret.size
                                    || !same_place(
                                        last.origin - origin,
                                        caret.origin - bounds.origin,
                                    )
                            }
                            (last, caret) => last.is_some() != caret.is_some(),
                        }
                    });
                    caret_moved || layout.line_height != last_layout.line_height
                });
            state.last_gutter_bounds = (last_layout.line_number_width > px(0.)).then(|| {
                editor_gutter_bounds(
                    input_bounds,
                    last_layout.line_number_width,
                    ghost_lines_height,
                    state.editor_paddings,
                    last_layout.gutter_side,
                )
            });
            state.last_layout = Some(last_layout.clone());
            state.last_bounds = Some(bounds);
            state.last_cursor = Some(state.cursor());
            state.set_input_bounds(input_bounds, cx);
            state.last_selected_range = Some(selected_range);
            state.scroll_size = scroll_size;
            state.scroll_height_f64 = scroll_height_f64;
            state.update_scroll_offset_parts(cursor_scroll_offset.x, final_scroll_y_f64, cx);
            state.deferred_scroll_offset = None;
            state.deferred_scroll_y_f64 = None;

            // Layout consumers need changed geometry, not another notification
            // for every paint of an unchanged input.
            if geometry_changed {
                cx.notify();
            }
        });

        PrepaintState {
            token_elements,
            hitbox,
            bounds,
            last_layout,
            line_numbers,
            line_number_baseline_offset,
            cursor_infos,
            cursor_scroll_offset,
            current_row,
            active_row,
            selection_paths,
            search_match_paths,
            bracket_matches,
            hover_highlight_path,
            hover_definition_hitbox,
            document_color_paths,
            range_decoration_fills,
            range_decoration_frames,
            gutter_decorations,
            indent_guides_path,
            fold_icon_layout,
            folded_lines,
            line_decoration_layout,
            spacer_backgrounds,
            ghost_first_line,
            ghost_lines,
            ghost_lines_height,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        input_bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, show_cursor, disabled, editor_style, editor_paddings) = {
            let state = self.state.read(cx);
            (
                state.focus_handle.clone(),
                state.show_cursor(window, cx),
                state.disabled,
                state.editor_style.clone(),
                state.editor_paddings,
            )
        };
        let focused = focus_handle.is_focused(window);
        let bounds = prepaint.bounds;
        let text_align = prepaint.last_layout.text_align;

        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.state.clone()),
            cx,
        );
        // The platform's IME panel opens at the caret; tell it when that moves.
        if focused {
            let anchor = (bounds.origin, prepaint.last_layout.cursor_bounds);
            let moved = self.state.update(cx, |state, _| {
                state.ime_anchor.replace(anchor) != Some(anchor)
            });
            if moved {
                window.invalidate_character_coordinates();
            }
        } else if self.state.read(cx).ime_anchor.is_some() {
            // Focused again, it reports its caret again.
            self.state.update(cx, |state, _| state.ime_anchor = None);
        }

        // Paint multi line text
        let line_height = window.line_height();
        let origin = bounds.origin;

        let active_line_color = editor_style
            .editor_active_line
            .map(|color| if disabled { color.opacity(0.5) } else { color });
        let editor_background = if disabled {
            editor_style.background.opacity(0.5)
        } else {
            editor_style.background
        };
        let line_backgrounds = prepaint
            .line_decoration_layout
            .backgrounds
            .iter()
            .chain(&prepaint.spacer_backgrounds)
            .map(|&(top, height, color)| {
                (
                    origin.y + top,
                    height,
                    if disabled { color.opacity(0.5) } else { color },
                )
            })
            .collect::<Vec<_>>();

        for &(y, height, color) in &line_backgrounds {
            window.paint_quad(fill(
                Bounds::new(
                    point(input_bounds.origin.x, y),
                    size(bounds.size.width, height),
                ),
                color,
            ));
        }

        for background in std::mem::take(&mut prepaint.folded_lines.backgrounds) {
            window.paint_quad(background);
        }

        // Paint active line
        if let Some(line_numbers) = prepaint.line_numbers.as_ref() {
            // Each item is the normal lines, painted where its row is laid out.
            for (((_, rows), &buffer_line), (top, _)) in line_numbers
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
                .zip(prepaint.last_layout.row_extents())
            {
                let is_active = prepaint.active_row == Some(buffer_line);
                let p = point(input_bounds.origin.x, origin.y + top);
                let height = line_height * *rows as f32;
                // Paint the current line background
                if is_active {
                    if let Some(bg_color) = active_line_color {
                        window.paint_quad(fill(
                            Bounds::new(p, size(bounds.size.width, height)),
                            bg_color,
                        ));
                    }
                }
            }
        }

        // Prepaint has already scrolled the bounds. Each row adds its own alignment.
        let text_x = origin.x + prepaint.last_layout.text_origin_x;
        let gutter_bounds = editor_gutter_bounds(
            input_bounds,
            prepaint.last_layout.line_number_width,
            prepaint.ghost_lines_height,
            editor_paddings,
            prepaint.last_layout.gutter_side,
        );
        let text_mask = (prepaint.last_layout.line_number_width > px(0.)).then(|| ContentMask {
            bounds: editor_text_bounds(
                window.content_mask().bounds,
                gutter_bounds,
                prepaint.last_layout.gutter_side,
            ),
        });

        let cursor_row_y = window.with_content_mask(text_mask, |window| {
            // Paint glyph backgrounds
            //
            // gpui's `paint` only draws glyphs, underlines, and strikethroughs, so decoration
            // backgrounds need their own pass. It runs ahead of the indent guides, selections,
            // and text so a highlighted range sits under them instead of covering them.
            //
            // Every row is painted where it is laid out: past the ghost lines
            // and the spacers above it.
            for (line, (top, _)) in prepaint
                .last_layout
                .lines
                .iter()
                .zip(prepaint.last_layout.row_extents())
            {
                let p = point(text_x, origin.y + top);

                line.paint_background(
                    p,
                    line_height,
                    prepaint.last_layout.content_width,
                    window,
                    cx,
                );
            }

            // Paint indent guides
            if let Some(guides) = prepaint.indent_guides_path.take() {
                if let Some(path) = guides.normal {
                    window.paint_path(path, editor_style.border.opacity(0.85));
                }
                if let Some(path) = guides.active {
                    window.paint_path(path, editor_style.muted_foreground.opacity(0.6));
                }
            }

            // Application decorations sit below the user's selection.
            for (path, color) in &prepaint.range_decoration_fills {
                window.paint_path(path.clone(), *color);
            }
            for (path, color) in &prepaint.range_decoration_frames {
                window.paint_path(path.clone(), *color);
            }

            // Paint selections
            if window.is_window_active() {
                let secondary_selection = Hsla {
                    s: 0.1,
                    ..editor_style.selection
                };
                for (path, is_active) in prepaint.search_match_paths.iter() {
                    window.paint_path(path.clone(), secondary_selection);

                    if *is_active {
                        window.paint_path(path.clone(), editor_style.selection);
                    }
                }

                for path in prepaint.selection_paths.drain(..) {
                    window.paint_path(path, editor_style.selection);
                }

                // Over the active line, the selections and the search matches,
                // so the outline shows on all of them.
                for outline in prepaint.bracket_matches.drain(..) {
                    window.paint_quad(outline);
                }

                // Paint hover highlight
                if let Some(path) = prepaint.hover_highlight_path.take() {
                    window.paint_path(path, secondary_selection);
                }
            }

            // Paint document colors
            for (path, color) in prepaint.document_color_paths.iter() {
                let color = if disabled { color.opacity(0.5) } else { *color };
                window.paint_path(path.clone(), color);
            }

            // Paint text with inline completion ghost line support
            let ghost_lines = &prepaint.ghost_lines;
            let has_ghost_lines = !ghost_lines.is_empty();

            // Track the y-position of the cursor row for positioning the first line suffix
            let mut cursor_row_y = None;

            for ((line, &buffer_line), (top, height)) in prepaint
                .last_layout
                .lines
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
                .zip(prepaint.last_layout.row_extents())
            {
                let row = buffer_line;
                let line_y = origin.y + top;
                let p = point(text_x, line_y);

                // Paint the actual line
                line.paint(
                    p,
                    line_height,
                    prepaint.last_layout.content_width,
                    window,
                    cx,
                );
                if Some(row) == prepaint.current_row {
                    cursor_row_y = Some(line_y);
                }

                // After the cursor row, paint ghost lines (which shifts subsequent content down)
                if has_ghost_lines && Some(row) == prepaint.current_row {
                    let mut ghost_y = line_y + height;
                    let view = window.content_mask().bounds;

                    for ghost_line in ghost_lines {
                        let ghost_p = point(text_x, ghost_y);

                        // Paint background for ghost line. It is as wide as the view,
                        // however far the text is scrolled, because a mark that goes from
                        // the line above to the one below passes behind it.
                        let ghost_bounds = Bounds::new(
                            point(view.origin.x, ghost_y),
                            size(view.size.width, line_height),
                        );
                        window.paint_quad(fill(ghost_bounds, editor_background));

                        // Paint ghost line text
                        _ = ghost_line.paint(
                            ghost_p,
                            line_height,
                            text_align,
                            Some(prepaint.last_layout.content_width),
                            window,
                            cx,
                        );
                        ghost_y += line_height;
                    }
                }
            }

            for element in &mut prepaint.token_elements {
                element.paint(window, cx);
            }
            for placeholder in &mut prepaint.folded_lines.placeholders {
                placeholder.paint(window, cx);
            }

            // Paint blinking cursors (shared blink state for all carets)
            if focused && show_cursor {
                for cursor_info in prepaint.cursor_infos_with_scroll() {
                    window.paint_quad(fill(
                        snap_caret_to_device_pixels(cursor_info.bounds, window.scale_factor()),
                        editor_style.caret,
                    ));
                }
            }

            cursor_row_y
        });

        // Paint line numbers
        if let Some(line_numbers) = prepaint.line_numbers.as_ref() {
            // The gutter is a fixed overlay above horizontally scrolling text.
            // Always give it an opaque editor background when the theme does not
            // provide a dedicated gutter color, and cover the complete gutter so
            // text cannot show through its right-side spacing/fold-icon area.
            let gutter_bg = editor_style
                .editor_gutter_background
                .unwrap_or(editor_background);
            window.paint_quad(fill(gutter_bounds, gutter_bg));
            for &(y, height, color) in &line_backgrounds {
                window.paint_quad(fill(
                    Bounds::new(
                        point(gutter_bounds.origin.x, y),
                        size(gutter_bounds.size.width, height),
                    ),
                    color,
                ));
            }
            let folding = self.state.read(cx).mode.is_folding();

            // Each item is the normal lines, numbered where its row is laid
            // out, so a spacer row has no number.
            for (((line_no, rows), &buffer_line), (top, _)) in line_numbers
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
                .zip(prepaint.last_layout.row_extents())
            {
                let y = origin.y + top;
                let is_active = prepaint.active_row == Some(buffer_line);

                let height = line_height * *rows as f32;
                // paint active line number background
                if is_active {
                    if let Some(bg_color) = active_line_color {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(gutter_bounds.origin.x, y),
                                size(gutter_bounds.size.width, height),
                            ),
                            bg_color,
                        ));
                    }
                }

                let x = line_number_x(&prepaint.last_layout, folding, line_no.width);
                let p = point(
                    input_bounds.origin.x + x,
                    y + prepaint.line_number_baseline_offset,
                );
                _ = line_no.paint(p, line_height, TextAlign::Left, None, window, cx);
            }
        }

        for mark in std::mem::take(&mut prepaint.gutter_decorations) {
            window.paint_quad(mark);
        }

        // Paint fold icons (only visible on hover or for current line)
        self.paint_fold_icons(
            &mut prepaint.fold_icon_layout,
            prepaint.active_row,
            window,
            cx,
        );

        for (bounds, icon, color) in std::mem::take(&mut prepaint.line_decoration_layout.icons) {
            let _ = window.paint_svg(
                bounds,
                icon,
                None,
                gpui::TransformationMatrix::default(),
                color,
                cx,
            );
        }
        if let Some(hitbox) = prepaint.hover_definition_hitbox.as_ref()
            && !window.modifiers().alt
        {
            window.set_cursor_style(gpui::CursorStyle::PointingHand, &hitbox);
        }

        // Paint inline completion first line suffix (after cursor on same line)
        window.with_content_mask(text_mask, |window| {
            if focused {
                if let Some(first_line) = &prepaint.ghost_first_line {
                    let active_cursor = prepaint
                        .cursor_infos_with_scroll()
                        .into_iter()
                        .find(|info| info.is_active);
                    if let (Some(cursor_info), Some(cursor_row_y)) = (active_cursor, cursor_row_y) {
                        // Paint background to cover any existing text
                        let bg_bounds = ghost_first_line_bounds(
                            first_line,
                            cursor_info.bounds,
                            cursor_row_y,
                            line_height,
                        );
                        window.paint_quad(fill(bg_bounds, editor_background));

                        // Paint first line completion text
                        let p = bg_bounds.origin;
                        _ = first_line.paint(p, line_height, text_align, None, window, cx);
                    }
                }
            }
        });

        self.paint_mouse_listeners(&prepaint.hitbox, window, cx);
    }
}

/// Split placeholder text into display lines and trim runs to each line.
fn placeholder_line_runs<'a>(
    display_text: &'a str,
    runs: &[TextRun],
) -> Vec<(&'a str, Vec<TextRun>)> {
    let mut result = Vec::new();
    let mut line_offset = 0;

    for line in display_text.split('\n') {
        let line_runs = runs_for_range(runs, line_offset, &(0..line.len()));
        debug_assert_eq!(
            line_runs.iter().map(|run| run.len).sum::<usize>(),
            line.len()
        );
        result.push((line, line_runs));
        // Advance in the whole-placeholder coordinate space, including the separator.
        line_offset += line.len() + 1;
    }

    result
}

/// Shape a line of the placeholder, which ends in an ellipsis when it is wider
/// than `width`. If only the ellipsis would be left, the line is cut instead.
fn shape_placeholder_line(
    line: SharedString,
    width: Pixels,
    font_size: Pixels,
    runs: &[TextRun],
    window: &Window,
) -> ShapedLine {
    let text_system = window.text_system();
    // The wrapper adds up single characters, which can be wider than the shaped
    // text (joined Arabic letters), so it is only asked about a line that is too wide.
    let shaped_line = text_system.shape_line(line.clone(), font_size, runs, None);
    if line.is_empty() || shaped_line.width.floor() <= width {
        return shaped_line;
    }

    let (line, runs) = text_system
        .line_wrapper(window.text_style().font(), font_size)
        .truncate_line(line, width, "…", runs, TruncateFrom::End);
    // The wrapper drops punctuation before the ellipsis, which can be all of a
    // pattern such as `(___) ___-____`.
    if line == "…" {
        return shaped_line;
    }
    text_system.shape_line(line, font_size, &runs, None)
}

/// Get the runs for the given range.
///
/// The range is the byte range of the wrapped line.
pub(super) fn runs_for_range(
    runs: &[TextRun],
    line_offset: usize,
    range: &Range<usize>,
) -> Vec<TextRun> {
    let mut result = vec![];
    let range = (line_offset + range.start)..(line_offset + range.end);
    let mut cursor = 0;

    for run in runs {
        let run_start = cursor;
        let run_end = cursor + run.len;

        if run_end <= range.start {
            cursor = run_end;
            continue;
        }

        if run_start >= range.end {
            break;
        }

        let start = range.start.max(run_start) - run_start;
        let end = range.end.min(run_end) - run_start;
        let len = end - start;

        if len > 0 {
            result.push(TextRun { len, ..run.clone() });
        }

        cursor = run_end;
    }

    result
}

/// Where a windowed line sits in the current layout.
struct WindowedLine<'a> {
    visible_index: usize,
    buffer_line: usize,
    visible: &'a Range<Pixels>,
    run_offset: usize,
}

/// Start offsets of `runs`, so a row deep into a long line finds its runs without rescanning
/// every run before it.
struct RunIndex<'a> {
    runs: &'a [TextRun],
    starts: Vec<usize>,
}

impl<'a> RunIndex<'a> {
    fn new(runs: &'a [TextRun]) -> Self {
        let starts = runs
            .iter()
            .scan(0, |start, run| {
                let run_start = *start;
                *start += run.len;
                Some(run_start)
            })
            .collect();
        Self { runs, starts }
    }

    /// Same as [`runs_for_range`] over all the runs.
    fn runs_for_range(&self, line_offset: usize, range: &Range<usize>) -> Vec<TextRun> {
        let start = line_offset + range.start;
        // The last run starting at or before `start` is the first one that can overlap it.
        let first = self
            .starts
            .partition_point(|&s| s <= start)
            .saturating_sub(1);
        let Some(&skipped) = self.starts.get(first) else {
            return Vec::new();
        };
        runs_for_range(
            &self.runs[first..],
            0,
            &(start - skipped..line_offset + range.end - skipped),
        )
    }
}

/// Clip sorted `styles` to the sorted, disjoint `ranges`, splitting styles
/// that span several ranges and dropping coverage in the gaps between them.
fn clip_styles_to_ranges(
    styles: Vec<(Range<usize>, HighlightStyle)>,
    ranges: &[Range<usize>],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut result = Vec::with_capacity(styles.len());
    let mut range_ix = 0;

    for (style_range, style) in styles {
        while range_ix < ranges.len() && ranges[range_ix].end <= style_range.start {
            range_ix += 1;
        }

        let mut ix = range_ix;
        while ix < ranges.len() && ranges[ix].start < style_range.end {
            let start = style_range.start.max(ranges[ix].start);
            let end = style_range.end.min(ranges[ix].end);
            if start < end {
                result.push((start..end, style));
            }
            ix += 1;
        }
    }

    result
}

/// Snap run boundaries to char boundaries of `text` and cap them at its
/// length. Style ranges are byte offsets that can drift off char boundaries
/// (a stale syntax tree, a range in the wrong coordinate space) and the
/// platform text system panics when a run splits a multi-byte character.
///
/// Returns `None` when the runs are already aligned (the common case).
pub(super) fn align_runs_to_char_boundaries(text: &str, runs: &[TextRun]) -> Option<Vec<TextRun>> {
    let mut end = 0;
    let aligned = runs.iter().all(|run| {
        end += run.len;
        end <= text.len() && text.is_char_boundary(end)
    });
    if aligned {
        return None;
    }

    let mut result = Vec::with_capacity(runs.len());
    let mut cursor = 0;
    let mut raw_end = 0;
    for run in runs {
        raw_end = (raw_end + run.len).min(text.len());
        let mut end = raw_end;
        while !text.is_char_boundary(end) {
            end += 1;
        }
        if end > cursor {
            result.push(TextRun {
                len: end - cursor,
                ..run.clone()
            });
            cursor = end;
        }
    }

    Some(result)
}

fn split_run_for_ime_underline(
    run: TextRun,
    run_range: Range<usize>,
    marked_range: Option<Range<usize>>,
    marked_underline: Option<UnderlineStyle>,
) -> SmallVec<[TextRun; 3]> {
    if run.len == 0 {
        return SmallVec::new();
    }

    let Some(marked) = marked_range else {
        return [run].into_iter().collect();
    };

    let intersection_start = run_range.start.max(marked.start);
    let intersection_end = run_range.end.min(marked.end);
    if intersection_start >= intersection_end {
        return [run].into_iter().collect();
    }

    [
        TextRun {
            len: intersection_start - run_range.start,
            ..run.clone()
        },
        TextRun {
            len: intersection_end - intersection_start,
            underline: marked_underline,
            ..run.clone()
        },
        TextRun {
            len: run_range.end - intersection_end,
            ..run
        },
    ]
    .into_iter()
    .filter(|run| run.len > 0)
    .collect()
}

/// Whether any of these runs paints a glyph background, used to skip the background
/// paint pass for lines without highlights.
fn has_background(runs: &[TextRun]) -> bool {
    runs.iter().any(|run| run.background_color.is_some())
}

fn split_runs_by_bg_segments(
    start_offset: usize,
    runs: &[TextRun],
    bg_segments: &[(Range<usize>, Hsla)],
) -> Vec<TextRun> {
    let mut result = vec![];

    let mut cursor = start_offset;
    for run in runs {
        let mut run_start = cursor;
        let run_end = cursor + run.len;

        for (bg_range, bg_color) in bg_segments {
            if run_end <= bg_range.start || run_start >= bg_range.end {
                continue;
            }

            // Overlap exists
            if run_start < bg_range.start {
                // Add the part before the background range
                result.push(TextRun {
                    len: bg_range.start - run_start,
                    ..run.clone()
                });
            }

            // Add the overlapping part with background color
            let overlap_start = run_start.max(bg_range.start);
            let overlap_end = run_end.min(bg_range.end);
            let text_color = if bg_color.l >= 0.5 {
                gpui::black()
            } else {
                gpui::white()
            };

            let run_len = overlap_end.saturating_sub(overlap_start);
            if run_len > 0 {
                result.push(TextRun {
                    len: run_len,
                    color: text_color,
                    ..run.clone()
                });

                cursor = bg_range.end;
                run_start = cursor;
            }
        }

        if run_end > cursor {
            // Add the part after the background range
            result.push(TextRun {
                len: run_end - cursor,
                ..run.clone()
            });
        }

        cursor = run_end;
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{
        Editor, EditorMode, EditorState, FoldPlaceholderRenderer, FoldRange, GutterDecoration,
        GutterDecorationCollection, OverviewRulerDecoration, OverviewRulerDecorationCollection,
        Position, RangeDecoration, Redo, TextDecoration, Undo,
    };
    use crate::input::{InputHit, InputHitArea};
    use crate::{ScrollbarMode, ScrollbarStyles, ScrollbarTheme, Theme};
    use gpui::{
        AppContext as _, Context, EntityInputHandler as _, ListAlignment, ListOffset, ListState,
        Render, TestAppContext, VisualTestContext, div, list,
    };

    struct FontSizeHarness(Entity<crate::input::TextareaState>, Pixels);

    impl Render for FontSizeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().text_size(self.1).child(
                div()
                    .w(px(240.))
                    .child(crate::input::Textarea::new(&self.0)),
            )
        }
    }

    /// A larger font at the same width re-wraps the text into more rows: an
    /// auto-growing field takes their height without any other redraw.
    #[gpui::test]
    fn auto_grow_textarea_follows_rewrap_at_unchanged_width(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let long = "5277e49f-ad10-4d1c-9ce1-0123456789ab-5277e49f-ad10-4d1c-9ce1-0123456789ab";
        let (view, cx) = cx.add_window_view(move |window, cx| {
            FontSizeHarness(
                cx.new(|cx| {
                    crate::input::TextareaState::new(window, cx)
                        .auto_grow(1, 20)
                        .default_value(long)
                }),
                px(12.),
            )
        });
        let field = view.read_with(cx, |view, _| view.0.clone());
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
        view.update(cx, |view, cx| {
            view.1 = px(24.);
            cx.notify();
        });
        // Only the event loop and the frames the input itself asks for.
        cx.run_until_parked();
        while cx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
            cx.run_until_parked();
        }
        let (height, line, wrapped) = field.read_with(cx, |f, _| {
            (
                f.text_bounds().unwrap().size.height,
                f.line_height().unwrap(),
                f.display_map().wrap_row_count(),
            )
        });
        assert!(wrapped > 4, "{wrapped} rows");
        assert!(
            height >= line * wrapped as f32 - px(0.01),
            "{height:?} for {wrapped} rows of {line:?}"
        );
    }

    /// An auto-growing field has the height for a new font in the frame that draws it: no line
    /// is left for a later one.
    #[gpui::test]
    fn auto_grow_textarea_wraps_a_new_font_in_the_same_frame(cx: &mut TestAppContext) {
        TEST_WRAP_BUDGET.with(|budget| budget.set(Some(Duration::ZERO)));
        cx.update(crate::init);
        let text = "some words to wrap in a narrow field\n".repeat(20);
        let (view, cx) = cx.add_window_view(move |window, cx| {
            FontSizeHarness(
                cx.new(|cx| {
                    crate::input::TextareaState::new(window, cx)
                        .auto_grow(1, 500)
                        .default_value(text)
                }),
                px(12.),
            )
        });
        let field = view.read_with(cx, |view, _| view.0.clone());
        let mut previous = 0;
        for font_size in [12., 24., 16.] {
            view.update(cx, |view, _| view.1 = px(font_size));
            draw_frame(cx);
            field.read_with(cx, |field, _| {
                let rows = field.display_map().wrap_row_count();
                assert!(!field.display_map.has_stale_lines());
                assert_ne!(rows, previous);
                previous = rows;
                let (height, line) = (
                    field.text_bounds().unwrap().size.height,
                    field.line_height().unwrap(),
                );
                assert!(
                    (height - line * rows as f32).abs() < line,
                    "{font_size} px: {height:?} for {rows} rows of {line:?}"
                );
            });
        }
    }

    struct FirstFrameHarness(Option<Entity<crate::input::TextareaState>>);

    impl Render for FirstFrameHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(
                div().w(px(240.)).children(
                    self.0
                        .clone()
                        .map(|field| crate::input::Textarea::new(&field)),
                ),
            )
        }
    }

    /// A field added to a window already on screen (a new row, a screen that
    /// opens) is laid out at its wrapped height in its first frame, so what
    /// sits below it doesn't move in the next one.
    #[gpui::test]
    fn auto_grow_textarea_has_its_wrapped_height_in_the_first_frame(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let long = "5277e49f-ad10-4d1c-9ce1-0123456789ab-5277e49f-ad10-4d1c-9ce1-0123456789ab";
        let (view, cx) = cx.add_window_view(|_, _| FirstFrameHarness(None));
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        draw(cx);
        // The field arrives in a window already on screen, as a new row does.
        let field = cx.update(|window, cx| {
            let field = cx.new(|cx| {
                crate::input::TextareaState::new(window, cx)
                    .auto_grow(1, 20)
                    .default_value(long)
            });
            view.update(cx, |view, _| view.0 = Some(field.clone()));
            field
        });
        let mut heights = Vec::new();
        for _ in 0..2 {
            draw(cx);
            heights.push(field.read_with(cx, |f, _| f.text_bounds().unwrap().size.height));
        }
        let (line, wrapped) = field.read_with(cx, |f, _| {
            (f.line_height().unwrap(), f.display_map().wrap_row_count())
        });
        assert!(wrapped > 1, "{wrapped} rows");
        assert!(
            heights[0] >= line * wrapped as f32 - px(0.01),
            "first frame {:?} for {wrapped} rows of {line:?}",
            heights[0]
        );
        assert_eq!(
            heights[0], heights[1],
            "the height moved after the first frame"
        );
    }

    #[gpui::test]
    fn auto_grow_textarea_has_its_unwrapped_height_in_the_frame_that_stops_wrapping(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let text = ["a line long enough to wrap in a field as narrow as this one"; 3].join("\n");
        let (view, cx) = cx.add_window_view(|window, cx| {
            FirstFrameHarness(Some(cx.new(|cx| {
                crate::input::TextareaState::new(window, cx)
                    .auto_grow(1, 20)
                    .default_value(text)
            })))
        });
        let field = view.read_with(cx, |view, _| view.0.clone().unwrap());
        // The end of an update draws a dirty window, so the height is read inside it.
        let mut rows_when = |wrap: bool| {
            cx.update(|window, cx| {
                field.update(cx, |field, cx| field.set_soft_wrap(wrap, window, cx));
                window.refresh();
                window.draw(cx).clear(cx);
                let field = field.read(cx);
                field.text_bounds().unwrap().size.height / field.line_height().unwrap()
            })
        };
        assert!(rows_when(true) > 3.);
        assert_eq!(rows_when(false), 3.);
        assert!(rows_when(true) > 3.);
    }

    struct PageHarness(Entity<crate::input::TextareaState>);

    impl Render for PageHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row = div()
                .flex()
                .w_full()
                .child(crate::input::Textarea::new(&self.0));
            let column = div()
                .w_full()
                .max_w(px(600.))
                .child(row)
                .child(div().w(px(391.)).h(px(20.)));
            let page = div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .child(column);
            div().size_full().flex().child(page)
        }
    }

    /// A page beside a sidebar is first sized by its content, so layout asks for the field's
    /// height at a width it is never drawn at. That must not wrap the text there and back.
    #[gpui::test]
    fn drawing_a_key_in_an_auto_grow_textarea_does_not_wrap_the_text_again(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let text = ["a line long enough to wrap at the width it is drawn at"; 40].join("\n");
        let (view, cx) = cx.add_window_view(move |window, cx| {
            PageHarness(cx.new(|cx| {
                crate::input::TextareaState::new(window, cx)
                    .auto_grow(1, 11)
                    .default_value(text)
            }))
        });
        let field = view.read_with(cx, |view, _| view.0.clone());
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        draw(cx);
        cx.update(|window, cx| {
            field.update(cx, |field, cx| {
                field.replace_text_in_range(Some(0..0), "x", window, cx)
            })
        });
        let look = |cx: &mut VisualTestContext| {
            field.read_with(cx, |f, _| {
                (f.display_map().version(), f.display_map().wrap_width())
            })
        };
        let edited = look(cx);
        draw(cx);
        assert_eq!(look(cx), edited, "drawing the key wrapped the text again");
        let (height, line) = field.read_with(cx, |f, _| {
            (
                f.text_bounds().unwrap().size.height,
                f.line_height().unwrap(),
            )
        });
        assert_eq!(height, line * 11., "the field is as tall as its cap");
    }

    #[test]
    fn line_number_column_stays_at_three_digits_then_grows_up_to_nine() {
        assert_eq!(line_number_len(1), 3);
        assert_eq!(line_number_len(9), 3);
        assert_eq!(line_number_len(10), 3);
        assert_eq!(line_number_len(999), 3);
        assert_eq!(line_number_len(1_000), 4);
        assert_eq!(line_number_len(999_999), 6);
        assert_eq!(line_number_len(9_999_999), 7);
        assert_eq!(line_number_len(10_000_000), 8);
        assert_eq!(line_number_len(999_999_999), 9);
        assert_eq!(line_number_len(1_000_000_000), 9);
    }

    #[test]
    fn displayed_line_number_stays_within_nine_digits() {
        assert_eq!(displayed_line_number(42), 42);
        assert_eq!(displayed_line_number(9_999_999), 9_999_999);
        assert_eq!(displayed_line_number(10_000_000), 10_000_000);
        assert_eq!(displayed_line_number(999_999_999), 999_999_999);
        assert_eq!(displayed_line_number(1_000_000_000), 999_999_999);
    }

    struct DecorationHarness(Entity<EditorState>, Option<Pixels>);

    struct MeasuredLineNumbers(Pixels);

    impl EditorLineNumberRenderer for MeasuredLineNumbers {
        fn measure_line_numbers(&self, _: usize, _: &TextStyle, _: &Window) -> (Pixels, Pixels) {
            // Base must consume externally measured geometry without needing
            // the font or spacing configuration that produced it.
            (px(100.), self.0)
        }

        fn resolve_line_number_baseline_offset(&self, _: &TextStyle, _: &Window) -> Pixels {
            px(0.)
        }

        fn shape_line_number(
            &self,
            number: usize,
            _: bool,
            _: &TextStyle,
            window: &Window,
            _: &App,
        ) -> ShapedLine {
            let mut style = TextStyle::default();
            style.font_family = ".SystemUIFont".into();
            let label: SharedString = number.to_string().into();
            window.text_system().shape_line(
                label.clone(),
                px(32.),
                &[style.to_run(label.len())],
                None,
            )
        }
    }

    #[test]
    fn fit_content_height_ignores_sub_device_pixel_excess() {
        // 5/3: a 20px row in a box taffy snapped to 33 device px (19.8px).
        assert_eq!(fit_content_height(px(20.), px(19.8), 5. / 3.), px(19.8));
        // 1.2: f32 layout gives 59.999996px for three 20px rows.
        assert_eq!(
            fit_content_height(px(60.), px(59.999996), 1.2),
            px(59.999996)
        );
        // A full device pixel more is real overflow.
        assert_eq!(fit_content_height(px(21.), px(19.8), 5. / 3.), px(21.));
        assert_eq!(fit_content_height(px(80.), px(60.), 1.2), px(80.));
        // Short content still fills the viewport.
        assert_eq!(fit_content_height(px(10.), px(60.), 1.), px(60.));
    }

    #[test]
    fn ceil_to_device_pixel_never_shrinks() {
        assert_eq!(ceil_to_device_pixel(px(20.), 1.), px(20.));
        let h = ceil_to_device_pixel(px(20.), 5. / 3.);
        assert!(h >= px(20.), "{h:?}");
        assert_eq!((f32::from(h) * 5. / 3.).round(), 34.);
    }

    struct ScaledTextareaHarness(Entity<crate::input::TextareaState>, Pixels);

    impl Render for ScaledTextareaHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(div().w(self.1).child(crate::input::Textarea::new(&self.0)))
        }
    }

    #[gpui::test]
    fn auto_grow_textarea_shrinks_in_the_first_wider_frame(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let field = cx.new(|cx| {
                crate::input::TextareaState::new(window, cx)
                    .auto_grow(2, 5)
                    .default_value(
                        "One two three four five six seven eight nine ten eleven twelve.",
                    )
            });
            ScaledTextareaHarness(field, px(96.))
        });
        let field = view.read_with(cx, |view, _| view.0.clone());
        draw_frame(cx);
        assert!(field.read_with(cx, |f, _| f.display_map().wrap_row_count() >= 5));

        // Inspect the very first layout at the new width. A second draw
        // would already have the new row count and hide the stale minimum.
        cx.update(|window, cx| {
            view.update(cx, |view, _| view.1 = px(736.));
            window.refresh();
            window.draw(cx).clear(cx);
            let field = field.read(cx);
            assert!(field.display_map().wrap_row_count() <= 2);
            assert_eq!(
                field.text_bounds().unwrap().size.height,
                field.line_height().unwrap() * 2.
            );
        });
    }

    fn textarea_layout(
        cx: &mut TestAppContext,
        scale: f32,
        text: &str,
        min_rows: usize,
        max_rows: usize,
    ) -> (Pixels, Pixels, Pixels) {
        cx.update(crate::init);
        let text = text.to_string();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let field = cx.new(|cx| {
                crate::input::TextareaState::new(window, cx)
                    .auto_grow(min_rows, max_rows)
                    .default_value(text)
            });
            ScaledTextareaHarness(field, px(240.))
        });
        cx.simulate_scale_factor_change(scale);
        let field = view.read_with(cx, |view, _| view.0.clone());
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
        field.read_with(cx, |field, _| {
            (
                field.text_bounds().unwrap().size.height,
                field.scroll_size.height,
                field.line_height().unwrap(),
            )
        })
    }

    #[gpui::test]
    fn empty_auto_grow_textarea_fits_its_line_at_fractional_scale(cx: &mut TestAppContext) {
        let (height, scroll, line) = textarea_layout(cx, 5. / 3., "", 1, 8);
        assert!(
            height >= line && height < line * 2.,
            "{height:?} for {line:?}"
        );
        assert!(scroll <= height, "scrollable {scroll:?} in {height:?}");
    }

    #[gpui::test]
    fn multi_line_auto_grow_textarea_does_not_scroll_at_1_2(cx: &mut TestAppContext) {
        let (height, scroll, line) = textarea_layout(cx, 1.2, "a\nb\nc", 1, 8);
        assert!(
            height >= line * 3. - px(0.01) && height < line * 4.,
            "{height:?}"
        );
        assert!(scroll <= height, "scrollable {scroll:?} in {height:?}");
    }

    #[gpui::test]
    fn auto_grow_textarea_at_its_cap_does_not_scroll(cx: &mut TestAppContext) {
        let (height, scroll, _) = textarea_layout(cx, 5. / 3., "1\n2\n3", 1, 3);
        assert!(scroll <= height, "scrollable {scroll:?} in {height:?}");
    }

    #[gpui::test]
    fn auto_grow_textarea_past_its_cap_still_scrolls(cx: &mut TestAppContext) {
        let (height, scroll, line) = textarea_layout(cx, 5. / 3., "1\n2\n3\n4\n5", 1, 3);
        assert!(height < line * 4., "{height:?}");
        assert!(scroll > height, "scrollable {scroll:?} in {height:?}");
    }

    impl Render for DecorationHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(gutter_icon_in_the_atlas())
                .child(match self.1 {
                    Some(gap) => Editor::new(&self.0)
                        .with_line_number_renderer(MeasuredLineNumbers(gap))
                        .into_any_element(),
                    None => Editor::new(&self.0).into_any_element(),
                })
        }
    }

    fn decoration_editor(
        cx: &mut TestAppContext,
        text: &str,
        wrap: bool,
    ) -> (Entity<EditorState>, gpui::WindowHandle<DecorationHarness>) {
        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
            let state = cx.new(|cx| {
                EditorState::new(window, cx)
                    .soft_wrap(wrap)
                    .folding(true)
                    .default_value(text)
            });
            editor = Some(state.clone());
            DecorationHarness(state, None)
        });
        (editor.unwrap(), window)
    }

    const GUTTER_ICON_PATH: &str = "icons/gutter-icon.svg";

    fn gutter_icon_color() -> Hsla {
        gpui::green()
    }

    fn gutter_icon_in_the_atlas() -> impl IntoElement {
        gpui::canvas(
            |_, _, _| {},
            |_, _, window, cx| {
                for (width, height) in (1..=128).flat_map(|side| {
                    [(side, side), (side, side + 1), (side + 1, side)]
                }) {
                    let side = |side: i32| px(side as f32 / window.scale_factor());
                    let _ = window.paint_svg(
                        Bounds::new(point(px(0.), px(0.)), size(side(width), side(height))),
                        GUTTER_ICON_PATH.into(),
                        Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="16" height="16"/></svg>"#),
                        gpui::TransformationMatrix::default(),
                        gpui::transparent_black(),
                        cx,
                    );
                }
            },
        )
        .absolute()
    }

    fn painted_gutter_icons(window: &Window) -> Vec<Bounds<Pixels>> {
        let scale = window.scale_factor();
        window
            .rendered_scene()
            .monochrome_sprites
            .iter()
            .filter(|sprite| sprite.color == gutter_icon_color())
            .map(|sprite| {
                Bounds::new(
                    point(
                        px(sprite.bounds.origin.x.0 / scale),
                        px(sprite.bounds.origin.y.0 / scale),
                    ),
                    size(
                        px(sprite.bounds.size.width.0 / scale),
                        px(sprite.bounds.size.height.0 / scale),
                    ),
                )
            })
            .collect()
    }

    struct Bands {
        icons: bool,
        asked: std::cell::RefCell<Vec<Range<usize>>>,
    }

    impl Bands {
        fn new(icons: bool) -> Rc<Self> {
            Rc::new(Self {
                icons,
                asked: Default::default(),
            })
        }
    }

    impl crate::input::LineDecorationProvider for Bands {
        fn line_decorations(
            &self,
            rows: Range<usize>,
            _: &App,
        ) -> Vec<crate::input::LineDecoration> {
            self.asked.borrow_mut().push(rows.clone());
            rows.map(|row| {
                crate::input::LineDecoration::new(row)
                    .with_background(gpui::red())
                    .with_gutter_icon(GUTTER_ICON_PATH, gutter_icon_color())
            })
            .collect()
        }

        fn has_gutter_icons(&self) -> bool {
            self.icons
        }
    }

    #[gpui::test]
    fn line_decorations_are_asked_for_the_visible_rows_on_every_frame(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"x\n".repeat(100), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let bands = Bands::new(false);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);

            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(bands.clone(), cx);
            });
            window.draw(cx).clear(cx);
            let visible = editor.read(cx).visible_row_range().unwrap();
            assert_eq!(visible.start, 0);
            assert!(visible.end < 100);
            assert_eq!(*bands.asked.borrow(), vec![visible]);

            editor.update(cx, |state, cx| {
                let height = state.last_layout.as_ref().unwrap().line_height;
                state.set_scroll_offset(point(px(0.), -height * 40.), cx);
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            let scrolled = editor.read(cx).visible_row_range().unwrap();
            assert!(scrolled.start >= 39, "{scrolled:?}");
            assert_eq!(bands.asked.borrow().len(), 3);
            assert_eq!(bands.asked.borrow().last(), Some(&scrolled));
        });
    }

    #[gpui::test]
    fn gutter_icons_need_a_provider_that_has_them_and_the_line_numbers(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "a\nb\nc", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let icon_width = |cx: &App| {
                editor
                    .read(cx)
                    .last_layout
                    .as_ref()
                    .unwrap()
                    .gutter_icon_width
            };
            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(Bands::new(false), cx);
            });
            window.draw(cx).clear(cx);
            assert!(painted_gutter_icons(window).is_empty());
            assert_eq!(icon_width(cx), px(0.));

            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(Bands::new(true), cx);
            });
            window.draw(cx).clear(cx);
            assert_eq!(painted_gutter_icons(window).len(), 3);
            let line_height = editor.read(cx).last_layout.as_ref().unwrap().line_height;
            assert_eq!(
                icon_width(cx),
                line_height * (GUTTER_ICON_SIZE + GUTTER_ICON_GAP)
            );

            editor.update(cx, |state, cx| state.set_line_number(false, window, cx));
            window.draw(cx).clear(cx);
            assert!(
                painted_gutter_icons(window).is_empty(),
                "no gutter, no icons"
            );
            assert_eq!(icon_width(cx), px(0.));
        });
    }

    #[gpui::test]
    fn line_backgrounds_cover_the_bounds_of_their_rows(cx: &mut TestAppContext) {
        let text = format!("{}\nshort\ntop\nhidden\nend\nlast", "word ".repeat(8));
        let (editor, window) = decoration_editor(cx, &text, true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(2, 4)], cx);
                state.display_map.set_folded(2, true);
                state.create_line_decorations_collection(Bands::new(false), cx);
            });
            window.draw(cx).clear(cx);

            let (layout, bounds, input_bounds) = {
                let state = editor.read(cx);
                (
                    state.last_layout.clone().unwrap(),
                    state.last_bounds.unwrap(),
                    state.input_bounds,
                )
            };
            assert!(layout.visible_buffer_lines.starts_with(&[0, 1, 2, 4]));
            let decorations = TextElement::new(editor.clone()).layout_line_decorations(
                input_bounds.origin.x,
                &bounds,
                &layout,
                cx,
            );
            assert!(decorations.icons.is_empty(), "no provider has gutter icons");
            assert_eq!(
                decorations.backgrounds.len(),
                layout.visible_buffer_lines.len()
            );

            let state = editor.read(cx);
            for (&(top, height, _), &row) in decorations
                .backgrounds
                .iter()
                .zip(&layout.visible_buffer_lines)
            {
                let row_bounds = state.row_bounds(row).unwrap();
                assert_eq!(
                    row_bounds.origin,
                    point(input_bounds.origin.x, bounds.origin.y + top)
                );
                assert_eq!(row_bounds.size, size(input_bounds.size.width, height));
            }
            assert!(decorations.backgrounds[0].1 > layout.line_height, "wrapped");
        });
    }

    #[gpui::test]
    fn line_backgrounds_are_painted_across_their_rows(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "one\ntwo\nthree", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(Bands::new(false), cx);
            });
            window.draw(cx).clear(cx);

            let red = gpui::Background::from(gpui::red());
            let painted = window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.background == red)
                .map(|quad| quad.bounds)
                .collect::<Vec<_>>();
            let state = editor.read(cx);
            for row in 0..3 {
                let band = state.row_bounds(row).unwrap().scale(window.scale_factor());
                assert!(
                    painted.iter().any(|bounds| bounds.intersect(&band) == band),
                    "row {row}: no red background over {band:?} in {painted:?}"
                );
            }
        });
    }

    #[gpui::test]
    fn gutter_icons_have_a_column_left_of_the_line_numbers(cx: &mut TestAppContext) {
        for rem_size in [16., 24., 32.] {
            for (lines, widest) in [(150, 99), (1_200, 999)] {
                let text = format!("{}\n{}", "wide ".repeat(80), "x\n".repeat(lines));
                let (editor, window) = decoration_editor(cx, &text, false);
                let mut cx = VisualTestContext::from_window(window.into(), cx);
                cx.update(|window, cx| {
                    window.set_rem_size(px(rem_size));
                    let padding = px(6.);
                    editor.update(cx, |state, _| {
                        state.set_editor_paddings(Edges {
                            left: padding,
                            ..Default::default()
                        });
                    });
                    window.draw(cx).clear(cx);
                    let line_number_width = |cx: &App| {
                        editor
                            .read(cx)
                            .last_layout
                            .as_ref()
                            .unwrap()
                            .line_number_width
                    };
                    let plain = line_number_width(cx);

                    let collection = editor.update(cx, |state, cx| {
                        let height = state.last_layout.as_ref().unwrap().line_height;
                        state.set_scroll_offset(point(px(0.), -height * (lines - 4) as f32), cx);
                        state.create_line_decorations_collection(Bands::new(true), cx)
                    });
                    window.draw(cx).clear(cx);
                    window.draw(cx).clear(cx);
                    assert!(editor.read(cx).visible_row_range().unwrap().start > widest);

                    let slot = line_number_width(cx) - plain;
                    let input_bounds = editor.read(cx).input_bounds;
                    let state = editor.read(cx);
                    let layout = state.last_layout.as_ref().unwrap();
                    let row_centers = layout
                        .visible_buffer_lines
                        .iter()
                        .map(|&row| {
                            state.row_bounds(row).unwrap().top() + layout.line_height.half()
                        })
                        .collect::<Vec<_>>();
                    let icon_size = layout.line_height * GUTTER_ICON_SIZE;
                    let icons_x = |window: &Window| {
                        let icons = painted_gutter_icons(window);
                        assert!(!icons.is_empty());
                        for icon in &icons {
                            assert!(
                                icon.left() >= input_bounds.left() - padding - px(1.)
                                    && icon.right() <= input_bounds.left() + slot + px(1.),
                                "{icon:?} is not in the column left of {lines} line numbers"
                            );
                            assert!(
                                (icon.size.width - icon_size).abs() <= px(1.)
                                    && icon.size.width == icon.size.height,
                                "{icon:?} is not a square of {icon_size:?} at rem {rem_size}"
                            );
                            assert!(
                                row_centers
                                    .iter()
                                    .any(|&center| (icon.center().y - center).abs() <= px(1.)),
                                "{icon:?} is not centered on a row at rem {rem_size}"
                            );
                        }
                        icons.iter().map(|icon| icon.left()).collect::<Vec<_>>()
                    };
                    let unscrolled = icons_x(window);

                    editor.update(cx, |state, cx| {
                        let offset = state.scroll_handle.offset();
                        state.set_scroll_offset(point(px(-200.), offset.y), cx);
                    });
                    window.draw(cx).clear(cx);
                    window.draw(cx).clear(cx);
                    assert!(editor.read(cx).scroll_handle.offset().x < px(0.));
                    assert_eq!(icons_x(window), unscrolled);

                    collection.clear(cx);
                    window.draw(cx).clear(cx);
                    assert_eq!(line_number_width(cx), plain);
                });
            }
        }
    }

    #[gpui::test]
    fn gutter_icons_keep_to_the_outer_edge_of_a_right_gutter(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"x\n".repeat(20), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_gutter_side(Side::Right, cx);
                state.create_line_decorations_collection(Bands::new(true), cx);
            });
            window.draw(cx).clear(cx);

            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let input_bounds = state.input_bounds;
            let slot = layout.gutter_icon_width;
            assert!(slot > px(0.));
            let (numbers_x, _) = gutter_column(layout, true, GutterColumn::LineNumbers);
            assert_eq!(
                numbers_x,
                layout.gutter_origin_x + LINE_NUMBER_RIGHT_MARGIN + FOLD_ICON_HITBOX_WIDTH
            );
            let icons = painted_gutter_icons(window);
            assert!(!icons.is_empty());
            for icon in &icons {
                assert!(
                    icon.left() >= input_bounds.right() - slot - px(1.),
                    "{icon:?} is not in the column right of the line numbers"
                );
                assert!(
                    (icon.right() - input_bounds.right()).abs() <= px(1.),
                    "{icon:?} is not at the outer edge"
                );
            }

            editor.update(cx, |state, cx| state.set_gutter_side(Side::Left, cx));
            window.draw(cx).clear(cx);
            let layout = editor.read(cx).last_layout.clone().unwrap();
            let (numbers_x, _) = gutter_column(&layout, true, GutterColumn::LineNumbers);
            assert!((numbers_x - layout.gutter_icon_width).abs() < px(0.01));
        });
    }

    fn show_inline_completion(editor: &Entity<EditorState>, text: &str, cx: &mut App) {
        editor.update(cx, |state, cx| {
            state.extras.inline_completion.item = Some(lsp_types::InlineCompletionItem {
                insert_text: text.into(),
                filter_text: None,
                range: None,
                command: None,
                insert_text_format: None,
            });
            cx.notify();
        });
    }

    #[gpui::test]
    fn rows_below_a_multiline_inline_completion_are_bounded_where_painted(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "one\ntwo\nthree\nfour", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(Bands::new(false), cx);
                state.set_cursor_position(lsp_types::Position::new(0, 3), window, cx);
            });
            window.draw(cx).clear(cx);
            let before: Vec<_> = (0..4)
                .map(|row| editor.read(cx).row_bounds(row).unwrap())
                .collect();
            let version = editor.read(cx).display_map().version();

            show_inline_completion(&editor, "\nghost\nghost", cx);
            window.draw(cx).clear(cx);

            let (layout, bounds, input_bounds) = {
                let state = editor.read(cx);
                let map = state.display_map();
                assert_eq!(map.version(), version);
                assert_eq!(map.display_row_count(), 4);
                assert_eq!(map.buffer_line_to_display_row_range(2), Some(2..3));
                (
                    state.last_layout.clone().unwrap(),
                    state.last_bounds.unwrap(),
                    state.input_bounds,
                )
            };
            let ghost = layout.line_height * 2.;
            assert_eq!(editor.read(cx).row_bounds(0), Some(before[0]));
            for row in 1..4 {
                let bounds = editor.read(cx).row_bounds(row).unwrap();
                assert_eq!(bounds.origin.y, before[row].origin.y + ghost, "row {row}");
                assert_eq!(bounds.size, before[row].size);
            }

            // Selections, search matches and range decorations take these corners.
            for (row, range) in [(0, 0..3), (1, 4..7), (2, 8..13), (3, 14..18)] {
                let corners =
                    TextElement::<EditorMode>::layout_range_corners(&range, &layout).unwrap();
                assert_eq!(
                    bounds.origin.y + corners[0].top_left.y,
                    editor.read(cx).row_bounds(row).unwrap().origin.y,
                    "row {row}"
                );
            }

            let decorations = TextElement::new(editor.clone()).layout_line_decorations(
                input_bounds.origin.x,
                &bounds,
                &layout,
                cx,
            );
            for (&(top, height, _), row) in decorations.backgrounds.iter().zip(0..4) {
                let row_bounds = editor.read(cx).row_bounds(row).unwrap();
                assert_eq!(row_bounds.origin.y, bounds.origin.y + top);
                assert_eq!(row_bounds.size.height, height);
            }
        });
    }

    #[gpui::test]
    fn what_stands_beside_a_row_follows_it_below_an_inline_completion(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "a\nfn b {\n    y\n}", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let (fold_icon, row) = cx.update(|window, cx| {
            let icons = record_fold_icons(&editor, cx);
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(1, 3)], cx);
                state.set_cursor_position(lsp_types::Position::new(0, 1), window, cx);
            });
            show_inline_completion(&editor, "\nghost\nghost", cx);
            window.draw(cx).clear(cx);

            let row = editor.read(cx).row_bounds(1).unwrap();
            let fold_icon = icons.borrow()[0];
            assert_eq!(fold_icon.center().y, row.center().y);

            editor.update(cx, |state, cx| {
                assert_eq!(state.range_to_bounds(&(2..4)).unwrap().top(), row.top());
                let content = state.last_bounds.unwrap();
                let name = state.bounds_for_range(2..4, content, window, cx).unwrap();
                assert_eq!(name.top(), row.top());
                let start = point(name.left() + px(1.), name.center().y);
                assert_eq!(state.character_index_for_point(start, window, cx), Some(2));
            });
            (fold_icon, row)
        });

        let beside_row = point(fold_icon.center().x, row.center().y);
        cx.simulate_mouse_move(beside_row, None, gpui::Modifiers::default());
        cx.simulate_click(beside_row, gpui::Modifiers::default());
        editor.read_with(&cx, |state, _| assert!(state.display_map().is_folded_at(1)));
    }

    /// An editor with focus in an active window, where brackets are outlined.
    fn bracket_editor(
        cx: &mut TestAppContext,
        text: &str,
        wrap: bool,
    ) -> (Entity<EditorState>, VisualTestContext) {
        let (editor, window) = decoration_editor(cx, text, wrap);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.activate_window();
            editor.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.run_until_parked();
        (editor, cx)
    }

    /// The bounds of the bracket outlines once the carets rest, in document order.
    fn bracket_outlines(
        editor: &Entity<EditorState>,
        cx: &mut VisualTestContext,
    ) -> Vec<Bounds<Pixels>> {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.executor()
            .advance_clock(crate::input::bracket_match::SEARCH_DELAY);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let color =
                gpui::Background::from(editor.read(cx).editor_style.foreground.opacity(0.5));
            let scale = window.scale_factor();
            let mut outlines = Vec::new();
            for quad in window.painted_quads() {
                let bounds = quad.bounds.map(|value| px(value.0 / scale));
                if quad.background == color && !outlines.contains(&bounds) {
                    outlines.push(bounds);
                }
            }
            outlines.sort_by_key(|outline| (outline.top(), outline.left()));
            outlines
        })
    }

    #[gpui::test]
    fn bracket_outlines_are_on_the_brackets_past_hints_wraps_and_ghost_lines(
        cx: &mut TestAppContext,
    ) {
        let text = format!("f(x,\n{})", "word ".repeat(6));
        let (editor, mut cx) = bracket_editor(cx, &text, true);
        editor.update(&mut cx, |state, cx| {
            state.extras.lsp.inlay_hints.inlays = vec![crate::input::lsp::Inlay {
                offset: 2,
                label: "name: ".into(),
                caret_before: false,
                hint: lsp_types::InlayHint {
                    position: lsp_types::Position::new(0, 2),
                    label: String::from("name: ").into(),
                    kind: Some(lsp_types::InlayHintKind::PARAMETER),
                    text_edits: None,
                    tooltip: None,
                    padding_left: None,
                    padding_right: None,
                    data: None,
                },
            }];
            state.set_selected_range(1..1, cx);
        });
        // Outlines are aligned to device pixels.
        let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);

        let before = bracket_outlines(&editor, &mut cx);
        assert_eq!(before.len(), 2);
        // The hint after the opening bracket is not part of its outline.
        assert!(near(before[0].size.width, before[1].size.width));
        let rows = editor.read_with(&cx, |state, _| [0, 1].map(|row| state.row_bounds(row)));
        let rows = rows.map(Option::unwrap);
        assert!(near(before[0].top(), rows[0].top()));
        assert!(rows[1].size.height > before[1].size.height * 1.5, "wrapped");
        assert!(near(before[1].bottom(), rows[1].bottom()));

        cx.update(|_, cx| show_inline_completion(&editor, "\nghost", cx));
        let after = bracket_outlines(&editor, &mut cx);
        assert_eq!(after.len(), 2);
        assert!(near(after[0].top(), before[0].top()));
        let ghost_line = before[1].size.height;
        assert!(near(after[1].top(), before[1].top() + ghost_line));
    }

    #[gpui::test]
    fn a_bracket_under_an_inline_completion_has_no_outline(cx: &mut TestAppContext) {
        let (editor, mut cx) = bracket_editor(cx, "f()", false);
        editor.update(&mut cx, |state, cx| state.set_selected_range(2..2, cx));
        let before = bracket_outlines(&editor, &mut cx);
        assert_eq!(before.len(), 2);

        cx.update(|_, cx| show_inline_completion(&editor, "value", cx));
        assert_eq!(bracket_outlines(&editor, &mut cx), before[..1]);

        editor.update(&mut cx, |state, cx| state.clear_inline_completion(cx));
        assert_eq!(bracket_outlines(&editor, &mut cx), before);
    }

    #[gpui::test]
    fn a_folded_bracket_has_no_outline(cx: &mut TestAppContext) {
        let (editor, mut cx) = bracket_editor(cx, "(\n)\nend", false);
        let open = bracket_outlines(&editor, &mut cx);
        assert_eq!(open.len(), 2);

        editor.update(&mut cx, |state, cx| {
            state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 2)], cx);
            assert!(state.set_folded(0, true, cx));
        });
        assert_eq!(bracket_outlines(&editor, &mut cx), open[..1]);
    }

    #[gpui::test]
    fn bracket_pair_colors_cycle_palette_mark_unmatched_and_respect_decorations_and_folds(
        cx: &mut TestAppContext,
    ) {
        struct Palette([Hsla; 3]);
        impl crate::input::HighlightStyleResolver for Palette {
            fn style(&self, _: &str) -> Option<HighlightStyle> {
                None
            }

            fn bracket_pair_colors(&self) -> &[Hsla] {
                &self.0
            }
        }

        let palette = [gpui::yellow(), gpui::blue(), gpui::green()];
        let err_color = gpui::red();
        let deco_color = gpui::black();

        // Line 0: `(((())))` (depths 0,1,2,3 -> palette 0,1,2,0) + `]` (unmatched -> err_color)
        // Line 1: `(\n)\n` to test folding clips hidden brackets cleanly.
        let (editor, window) = decoration_editor(cx, "(((())))]\n(\n)\n()", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_editor_style(crate::input::InputEditorStyle {
                    diagnostics: crate::input::DiagnosticColors {
                        error: err_color,
                        ..Default::default()
                    },
                    highlight_styles: std::sync::Arc::new(Palette(palette)),
                    ..Default::default()
                });
                state.set_bracket_pair_colors(true, window, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let styles = editor.read_with(&cx, |state, _| state.bracket_pair_highlight_styles(&[0..9]));
        let got: Vec<(Range<usize>, Option<Hsla>)> =
            styles.into_iter().map(|(r, s)| (r, s.color)).collect();
        assert_eq!(
            got,
            vec![
                (0..1, Some(palette[0])),
                (1..2, Some(palette[1])),
                (2..3, Some(palette[2])),
                (3..4, Some(palette[0])), // wraps around after 3rd color
                (4..5, Some(palette[0])),
                (5..6, Some(palette[2])),
                (6..7, Some(palette[1])),
                (7..8, Some(palette[0])),
                (8..9, Some(err_color)), // unmatched `]`
            ]
        );

        // Application decorations override bracket pair colors, and folded lines draw cleanly.
        let _deco = editor.update(&mut cx, |state, cx| {
            let collection = state.create_decorations_collection(
                vec![crate::input::TextDecoration::new(
                    0..1,
                    HighlightStyle {
                        color: Some(deco_color),
                        ..Default::default()
                    },
                )],
                cx,
            );
            state.apply_highlighter_fold_candidates(vec![FoldRange::new(1, 3)], cx);
            assert!(state.set_folded(1, true, cx));
            collection
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let visible_lines = editor
                .read(cx)
                .last_layout
                .as_ref()
                .unwrap()
                .visible_buffer_lines
                .clone();
            let text_len = editor.read(cx).text.len();
            let composed = TextElement::new(editor.clone())
                .highlight_lines(&visible_lines, px(0.), 0..text_len, cx)
                .expect("composed highlight styles");
            let color_at = |byte: usize| {
                composed
                    .iter()
                    .find(|(r, _)| r.contains(&byte))
                    .and_then(|(_, s)| s.color)
            };
            // Decoration overrides byte 0 (`(`); remaining brackets keep depth colors and error color.
            assert_eq!(color_at(0), Some(deco_color));
            assert_eq!(color_at(1), Some(palette[1]));
            assert_eq!(color_at(2), Some(palette[2]));
            assert_eq!(color_at(3), Some(palette[0]));
            assert_eq!(color_at(8), Some(err_color));
            // Folded line 2 (`)`) is clipped out of the composed visible runs, while line 3 (`()`) stays colored.
            let line2_start = editor.read(cx).text.line_start_offset(2);
            let line3_start = editor.read(cx).text.line_start_offset(3);
            assert!(!composed.iter().any(|(r, _)| r.contains(&line2_start)));
            assert_eq!(color_at(line3_start), Some(palette[0]));
            assert_eq!(color_at(line3_start + 1), Some(palette[0]));
        });
    }

    #[gpui::test]
    fn bracket_pair_colors_skip_lines_longer_than_max_highlight_length(cx: &mut TestAppContext) {
        struct Palette([Hsla; 3]);
        impl crate::input::HighlightStyleResolver for Palette {
            fn style(&self, _: &str) -> Option<HighlightStyle> {
                None
            }

            fn bracket_pair_colors(&self) -> &[Hsla] {
                &self.0
            }
        }

        let palette = [gpui::yellow(), gpui::blue(), gpui::green()];
        let long_line = format!("    let x = [{}[]];\n", "[],".repeat(4000));
        assert!(long_line.len() > MAX_HIGHLIGHT_LINE_LENGTH);
        let doc = format!("fn f() {{\n{long_line}    let y = (1);\n}}\n");
        let line0_brace = doc.find('{').unwrap();
        let line1_start = doc.find('\n').unwrap() + 1;
        let line1_first_bracket = line1_start + long_line.find('[').unwrap();
        let line1_last_bracket = line1_start + long_line.rfind(']').unwrap();
        let line2_start = line1_start + long_line.len();
        let line2_open = doc[line2_start..].find('(').unwrap() + line2_start;
        let line2_close = doc[line2_start..].find(')').unwrap() + line2_start;
        let line3_brace = doc.rfind('}').unwrap();

        let (editor, window) = decoration_editor(cx, &doc, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_editor_style(crate::input::InputEditorStyle {
                    diagnostics: crate::input::DiagnosticColors {
                        error: gpui::red(),
                        ..Default::default()
                    },
                    highlight_styles: std::sync::Arc::new(Palette(palette)),
                    ..Default::default()
                });
                state.set_bracket_pair_colors(true, window, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let text_len = editor.read(cx).text.len();
            let composed = TextElement::new(editor.clone())
                .highlight_lines(&[0, 1, 2, 3], px(0.), 0..text_len, cx)
                .expect("composed highlight styles");
            let color_at = |byte: usize| {
                composed
                    .iter()
                    .find(|(r, _)| r.contains(&byte))
                    .and_then(|(_, s)| s.color)
            };
            // Surrounding normal lines keep exact nesting depth across the long line.
            assert_eq!(color_at(line0_brace), Some(palette[0]));
            assert_eq!(color_at(line2_open), Some(palette[1]));
            assert_eq!(color_at(line2_close), Some(palette[1]));
            assert_eq!(color_at(line3_brace), Some(palette[0]));
            // The >10 KB line is skipped without generating thousands of bracket style runs.
            assert_eq!(color_at(line1_first_bracket), None);
            assert_eq!(color_at(line1_last_bracket), None);
            assert!(
                composed.len() < 32,
                "long line should not emit per-bracket runs, got {}",
                composed.len()
            );
        });

        // A document consisting solely of one minified >10 KB line emits no bracket runs at all.
        let minified = format!("[{}[]]", "[],".repeat(4000));
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_value(minified, window, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let text_len = editor.read(cx).text.len();
            assert!(
                TextElement::new(editor.clone())
                    .highlight_lines(&[0], px(0.), 0..text_len, cx)
                    .is_none(),
                "single line exceeding MAX_HIGHLIGHT_LINE_LENGTH should skip bracket color styles"
            );
        });
    }

    #[gpui::test]
    fn the_lines_of_an_inline_completion_cover_the_view_when_scrolled(cx: &mut TestAppContext) {
        let line = "wide ".repeat(40);
        let (editor, window) = decoration_editor(cx, &format!("{line}\n{line}"), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_editor_style(crate::input::InputEditorStyle {
                    background: gpui::red(),
                    editor_gutter_background: Some(gpui::black()),
                    ..Default::default()
                });
                state.focus(window, cx);
                state.extras.inline_completion.item = Some(lsp_types::InlineCompletionItem {
                    insert_text: "\nghost\nghost".into(),
                    filter_text: None,
                    range: None,
                    command: None,
                    insert_text_format: None,
                });
                state.set_scroll_offset(point(px(-40.), px(0.)), cx);
            });
            window.draw(cx).clear(cx);

            let state = editor.read(cx);
            assert_eq!(state.scroll_offset().x, px(-40.));
            let red = gpui::Background::from(gpui::red());
            let rows = window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.background == red)
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 2, "one for each line below the caret");
            for row in rows {
                // A quad snaps to the nearest pixel, and the mask to the one outside.
                let mask = row.content_mask.bounds;
                let pixel = gpui::ScaledPixels::from(1.);
                assert!(
                    row.bounds.left() <= mask.left() + pixel
                        && row.bounds.right() >= mask.right() - pixel,
                    "{:?} leaves a part of {mask:?}",
                    row.bounds
                );
            }
        });
    }

    #[gpui::test]
    fn the_text_is_clipped_to_its_side_of_the_gutter(cx: &mut TestAppContext) {
        let text = format!("{}\n", "word ".repeat(40)).repeat(3);
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.create_decorations_collection(
                    vec![TextDecoration::new(
                        0..text.len(),
                        HighlightStyle {
                            background_color: Some(gpui::red()),
                            underline: Some(UnderlineStyle {
                                color: Some(gpui::red()),
                                thickness: px(1.),
                                wavy: false,
                            }),
                            ..Default::default()
                        },
                    )],
                    cx,
                );
            });

            for (line_number, side, placement) in [
                (true, Side::Left, ScrollbarPlacement::BottomRight),
                (true, Side::Right, ScrollbarPlacement::BottomRight),
                (true, Side::Left, ScrollbarPlacement::BottomLeft),
                (true, Side::Right, ScrollbarPlacement::BottomLeft),
                (false, Side::Left, ScrollbarPlacement::BottomRight),
                (false, Side::Right, ScrollbarPlacement::BottomRight),
            ] {
                editor.update(cx, |state, cx| {
                    state.set_line_number(line_number, window, cx);
                    state.set_gutter_side(side, cx);
                    state.set_scrollbar_placement(placement, cx);
                    state.set_scroll_offset(point(px(-100.), px(0.)), cx);
                });
                window.draw(cx).clear(cx);
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                let gutter = editor_gutter_bounds(
                    state.input_bounds,
                    layout.line_number_width,
                    px(0.),
                    state.editor_paddings,
                    side,
                )
                .scale(window.scale_factor());

                let red = gpui::Background::from(gpui::red());
                let backgrounds = window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| quad.background == red)
                    .map(|quad| (quad.bounds, quad.content_mask.bounds))
                    .collect::<Vec<_>>();
                let underlines = window
                    .painted_underlines()
                    .into_iter()
                    .filter(|underline| underline.color == gpui::red())
                    .map(|underline| (underline.bounds, underline.content_mask.bounds))
                    .collect::<Vec<_>>();
                for painted in [backgrounds, underlines] {
                    assert!(
                        painted.iter().any(|(bounds, _)| bounds.intersects(&gutter)),
                        "{side:?} gutter, line numbers {line_number}, {placement:?}: the text runs under the gutter"
                    );
                    for (bounds, mask) in painted {
                        let shown = bounds.intersect(&mask).intersect(&gutter);
                        assert!(
                            shown.size.width < gpui::ScaledPixels::from(1.),
                            "{side:?} gutter, line numbers {line_number}, {placement:?}: {bounds:?} under {mask:?} shows through the gutter {gutter:?}"
                        );
                    }
                }
            }
        });
    }

    #[gpui::test]
    fn a_gutter_on_the_right_leaves_the_text_at_the_left_edge(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"word ".repeat(40), true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let left = editor.read(cx).last_layout.clone().unwrap();
            editor.update(cx, |state, cx| state.set_gutter_side(Side::Right, cx));
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let right = state.last_layout.clone().unwrap();
            let width = state.input_bounds.size.width;

            assert!(left.line_number_width > px(0.));
            assert_eq!(right.line_number_width, left.line_number_width);
            assert_eq!(left.text_origin_x, left.line_number_width);
            assert_eq!(left.gutter_origin_x, px(0.));
            assert_eq!(right.text_origin_x, px(0.));
            assert_eq!(right.gutter_origin_x, width - right.line_number_width);
            assert!(right.wrap_width.is_some());
            assert_eq!(right.wrap_width, left.wrap_width);
            assert!(right.lines[0].wrapped_lines.len() > 1);
            assert_eq!(
                right.lines[0].wrapped_lines.len(),
                left.lines[0].wrapped_lines.len()
            );
        });
    }

    const GUTTER_ORDERS: [[GutterColumn; 4]; 6] = {
        use GutterColumn::*;
        [
            [FoldIcons, LineNumbers, Icons, Decorations],
            [FoldIcons, Icons, LineNumbers, Decorations],
            [LineNumbers, FoldIcons, Icons, Decorations],
            [LineNumbers, Icons, FoldIcons, Decorations],
            [Icons, FoldIcons, LineNumbers, Decorations],
            [Icons, LineNumbers, FoldIcons, Decorations],
        ]
    };

    fn inset_from_text(
        order: &[GutterColumn],
        column: GutterColumn,
        width: impl Fn(GutterColumn) -> Pixels,
    ) -> Pixels {
        order
            .iter()
            .take_while(|&&other| other != column)
            .fold(LINE_NUMBER_RIGHT_MARGIN, |inset, &other| {
                inset + width(other)
            })
    }

    #[test]
    fn a_gutter_order_lists_every_column_once() {
        use GutterColumn::*;
        assert_eq!(
            GutterColumn::order([]),
            [FoldIcons, LineNumbers, Icons, Decorations]
        );
        assert_eq!(
            GutterColumn::order([Icons]),
            [Icons, FoldIcons, LineNumbers, Decorations]
        );
        assert_eq!(
            GutterColumn::order([LineNumbers, LineNumbers, Icons, LineNumbers]),
            [LineNumbers, Icons, FoldIcons, Decorations]
        );
        assert_eq!(
            GutterColumn::order([Decorations, FoldIcons]),
            [Decorations, FoldIcons, LineNumbers, Icons]
        );
        for order in GUTTER_ORDERS {
            assert_eq!(GutterColumn::order(order), order);
        }
    }

    #[gpui::test]
    fn the_gutter_decoration_strip_is_a_gutter_column(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "one\ntwo\nthree", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let _strip = editor.update(cx, |state, cx| {
                state.create_gutter_decorations_collection(vec![GutterDecoration::new(0..3)], cx)
            });
            let strip = px(3.);
            for side in [Side::Left, Side::Right] {
                for (order, outermost) in [(vec![], true), (vec![GutterColumn::Decorations], false)]
                {
                    editor.update(cx, |state, cx| {
                        state.set_gutter_side(side, cx);
                        state.set_gutter_order(order, cx);
                    });
                    window.draw(cx).clear(cx);
                    let state = editor.read(cx);
                    let layout = state.last_layout.as_ref().unwrap();
                    assert_eq!(
                        layout.gutter_decorations_width,
                        strip + GUTTER_DECORATION_GAP
                    );
                    let x = gutter_decorations_x(layout, true, strip);
                    let gutter =
                        layout.gutter_origin_x..layout.gutter_origin_x + layout.line_number_width;
                    let from_text = if side.is_left() {
                        gutter.end - (x + strip)
                    } else {
                        x - gutter.start
                    };
                    if outermost {
                        assert_eq!(from_text, layout.line_number_width - strip, "{side:?}");
                    } else {
                        assert_eq!(from_text, LINE_NUMBER_RIGHT_MARGIN, "{side:?}");
                    }
                }
            }
        });
    }

    fn record_fold_icons(
        editor: &Entity<EditorState>,
        cx: &mut App,
    ) -> Rc<std::cell::RefCell<Vec<Bounds<Pixels>>>> {
        let icons = Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = icons.clone();
        editor.update(cx, |state, _| {
            let mut style = state.editor_style.clone();
            style.fold_icon_renderer = Some(Rc::new(move |_, _| {
                let record = record.clone();
                gpui::canvas(
                    move |bounds, _, _| record.borrow_mut().push(bounds),
                    |_, _, _, _| {},
                )
                .size_full()
                .into_any_element()
            }));
            state.set_editor_style(style);
        });
        icons
    }

    #[gpui::test]
    fn a_right_gutter_is_mirrored(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "a\n  b\nc\n".repeat(40).as_str(), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let icons = record_fold_icons(&editor, cx);
            let paddings = Edges {
                top: px(2.),
                right: px(7.),
                bottom: px(5.),
                left: px(7.),
            };
            editor.update(cx, |state, cx| {
                state.set_editor_paddings(paddings);
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 1)], cx);
                state.create_line_decorations_collection(Bands::new(true), cx);
            });

            let measure = |side: Side,
                           order: [GutterColumn; 4],
                           folding: bool,
                           window: &mut Window,
                           cx: &mut App| {
                editor.update(cx, |state, cx| {
                    state.set_gutter_side(side, cx);
                    state.set_gutter_order(order, cx);
                    state.set_folding(folding, window, cx);
                    state.set_selected_range(0..0, cx);
                });
                icons.borrow_mut().clear();
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.clone().unwrap();
                let input_bounds = state.input_bounds;
                let from_outer = |x: Pixels, width: Pixels| {
                    if side.is_left() {
                        x - (input_bounds.left() - paddings.left)
                    } else {
                        input_bounds.right() + paddings.right - (x + width)
                    }
                };
                let at = |x: Pixels, width: Pixels| from_outer(input_bounds.left() + x, width);

                let gutter = editor_gutter_bounds(
                    input_bounds,
                    layout.line_number_width,
                    px(0.),
                    paddings,
                    side,
                );
                let (numbers_x, numbers_width) =
                    gutter_column(&layout, folding, GutterColumn::LineNumbers);
                let (fold_x, _) = gutter_column(&layout, folding, GutterColumn::FoldIcons);
                assert!(layout.gutter_icon_width > px(0.));
                let gutter_icon = *painted_gutter_icons(window)
                    .first()
                    .expect("a gutter icon is painted");
                let gutter_icon = from_outer(gutter_icon.left(), gutter_icon.size.width);
                let mut spans = vec![
                    layout.gutter_icon_width,
                    from_outer(gutter.left(), gutter.size.width),
                    gutter.size.width,
                    at(numbers_x, numbers_width),
                    numbers_width,
                ];
                for width in [px(5.5), px(11.), numbers_width] {
                    spans.push(at(line_number_x(&layout, folding, width), width));
                }
                if folding {
                    spans.push(at(fold_x, FOLD_ICON_HITBOX_WIDTH));
                    let icon = *icons.borrow().first().expect("a fold icon is laid out");
                    spans.push(from_outer(icon.left(), icon.size.width));
                }
                let text_gap = if side.is_left() {
                    layout.text_origin_x - (layout.gutter_origin_x + layout.line_number_width)
                } else {
                    layout.gutter_origin_x - (layout.text_origin_x + layout.text_width)
                };
                (spans, gutter_icon, text_gap, layout.text_width)
            };

            for (order, folding) in GUTTER_ORDERS
                .into_iter()
                .flat_map(|order| [(order, true), (order, false)])
            {
                let (left, left_icon, left_gap, left_width) =
                    measure(Side::Left, order, folding, window, cx);
                let (right, right_icon, right_gap, right_width) =
                    measure(Side::Right, order, folding, window, cx);
                assert!(
                    (left_icon - right_icon).abs() <= px(1.),
                    "{order:?} with folding {folding}: the gutter icon is {left_icon:?} from the edge on the left, {right_icon:?} on the right"
                );
                assert_eq!(left.len(), right.len());
                for (ix, (left, right)) in left.iter().zip(&right).enumerate() {
                    assert!(
                        (*left - *right).abs() < px(0.01),
                        "span {ix}, {order:?} with folding {folding}: {left:?} on the left, {right:?} on the right"
                    );
                }
                assert_eq!(left_gap, px(0.));
                assert_eq!(right_gap, px(0.));
                assert_eq!(left_width, right_width);
            }
        });
    }

    #[gpui::test]
    fn the_gutter_order_counts_from_the_text(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "a\n  b\nc", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let icons = record_fold_icons(&editor, cx);
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 1)], cx);
                state.create_line_decorations_collection(Bands::new(true), cx);
            });
            for side in [Side::Left, Side::Right] {
                for order in GUTTER_ORDERS {
                    editor.update(cx, |state, cx| {
                        state.set_gutter_side(side, cx);
                        state.set_gutter_order(order, cx);
                        state.set_selected_range(0..0, cx);
                    });
                    icons.borrow_mut().clear();
                    window.draw(cx).clear(cx);
                    let state = editor.read(cx);
                    let layout = state.last_layout.clone().unwrap();
                    let input_bounds = state.input_bounds;
                    let from_text = |x: Pixels, width: Pixels| {
                        if side.is_left() {
                            input_bounds.left() + layout.text_origin_x - (x + width)
                        } else {
                            x - (input_bounds.left() + layout.text_origin_x + layout.text_width)
                        }
                    };
                    let numbers_width = line_number_column_width(&layout, true);
                    let digit = numbers_width / 3.;
                    let number = from_text(
                        input_bounds.left() + line_number_x(&layout, true, digit),
                        digit,
                    );
                    let icon = *icons.borrow().first().expect("a fold icon is laid out");
                    let icon = from_text(icon.left(), icon.size.width);
                    let icon_inset = (FOLD_ICON_HITBOX_WIDTH - FOLD_ICON_WIDTH).half();

                    let gutter_icon = *painted_gutter_icons(window)
                        .first()
                        .expect("a gutter icon is painted");
                    let gutter_icon_width = gutter_icon.size.width;
                    let gutter_icon = from_text(gutter_icon.left(), gutter_icon_width);
                    let slot = layout.gutter_icon_width;
                    assert!(slot > gutter_icon_width);

                    let width = |column| match column {
                        GutterColumn::FoldIcons => FOLD_ICON_HITBOX_WIDTH,
                        GutterColumn::LineNumbers => numbers_width,
                        GutterColumn::Icons => slot,
                        GutterColumn::Decorations => px(0.),
                    };
                    let number_from_text =
                        inset_from_text(&order, GutterColumn::LineNumbers, width);
                    let icon_from_text =
                        inset_from_text(&order, GutterColumn::FoldIcons, width) + icon_inset;
                    let numbers_inside =
                        number_from_text < inset_from_text(&order, GutterColumn::Icons, width);
                    let gutter_icon_from_text = inset_from_text(&order, GutterColumn::Icons, width)
                        + if numbers_inside {
                            slot - gutter_icon_width
                        } else {
                            px(0.)
                        };
                    assert!(
                        (gutter_icon - gutter_icon_from_text).abs() <= px(1.),
                        "{side:?} gutter, {order:?}: the gutter icon is {gutter_icon:?} from the text"
                    );
                    assert!(
                        (number - number_from_text).abs() < px(0.01),
                        "{side:?} gutter, {order:?}: the line number is {number:?} from the text"
                    );
                    assert!(
                        (icon - icon_from_text).abs() <= px(0.5),
                        "{side:?} gutter, {order:?}: the fold icon is {icon:?} from the text"
                    );
                }
            }
        });
    }

    #[gpui::test]
    fn a_click_lands_on_the_fold_icon_or_the_line_number_in_every_gutter(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "abc\n  b\nc", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(Bands::new(true), cx);
            });
        });
        for side in [Side::Left, Side::Right] {
            for order in GUTTER_ORDERS {
                let (on_number, on_icon) = cx.update(|window, cx| {
                    editor.update(cx, |state, cx| {
                        state.display_map.clear_folds();
                        state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 1)], cx);
                        state.set_gutter_side(side, cx);
                        state.set_gutter_order(order, cx);
                        state.set_selected_range(2..2, cx);
                    });
                    window.draw(cx).clear(cx);
                    let state = editor.read(cx);
                    let layout = state.last_layout.as_ref().unwrap();
                    let input_bounds = state.input_bounds;
                    let numbers_width = line_number_column_width(layout, true);
                    assert!(layout.gutter_icon_width > px(0.));
                    let width = |column| match column {
                        GutterColumn::FoldIcons => FOLD_ICON_HITBOX_WIDTH,
                        GutterColumn::LineNumbers => numbers_width,
                        GutterColumn::Icons => layout.gutter_icon_width,
                        GutterColumn::Decorations => layout.gutter_decorations_width,
                    };
                    let numbers_inset = inset_from_text(&order, GutterColumn::LineNumbers, width);
                    let fold_inset = inset_from_text(&order, GutterColumn::FoldIcons, width);
                    let center = |inset: Pixels, width: Pixels| {
                        let inset = inset + width.half();
                        if side.is_left() {
                            input_bounds.left() + layout.text_origin_x - inset
                        } else {
                            input_bounds.left() + layout.text_origin_x + layout.text_width + inset
                        }
                    };
                    let y = input_bounds.top() + layout.line_height.half();
                    (
                        point(center(numbers_inset, numbers_width), y),
                        point(center(fold_inset, FOLD_ICON_HITBOX_WIDTH), y),
                    )
                });

                cx.simulate_click(on_number, gpui::Modifiers::default());
                editor.read_with(&cx, |state, _| {
                    let at = if side.is_left() { 0 } else { 3 };
                    assert_eq!(state.selected_range(), at..at, "{side:?} gutter, {order:?}");
                    assert!(
                        !state.display_map.is_folded_at(0),
                        "{side:?} gutter, {order:?}"
                    );
                });

                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.simulate_click(on_icon, gpui::Modifiers::default());
                editor.read_with(&cx, |state, _| {
                    assert!(
                        state.display_map.is_folded_at(0),
                        "{side:?} gutter, {order:?}"
                    );
                });
            }
        }
    }

    #[gpui::test]
    fn horizontal_scrollbar_does_not_claim_clicks_in_the_right_gutter(cx: &mut TestAppContext) {
        let text = format!("{}\n", "long line ".repeat(30)).repeat(40);
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let click = cx.update(|window, cx| {
            Theme::global_mut(cx).scrollbar =
                ScrollbarTheme::new().with_mode(ScrollbarMode::Always);
            editor.update(cx, |state, cx| {
                state.set_gutter_side(Side::Right, cx);
                state.set_scrollbar_placement(ScrollbarPlacement::BottomLeft, cx);
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let (numbers_x, numbers_width) = gutter_column(layout, true, GutterColumn::LineNumbers);
            point(
                state.input_bounds.left() + numbers_x + numbers_width.half(),
                state.input_bounds.bottom() - px(2.),
            )
        });
        cx.simulate_click(click, gpui::Modifiers::default());
        editor.read_with(&cx, |state, _| {
            assert_ne!(
                state.selected_range(),
                0..0,
                "the click must reach the editor"
            );
        });
    }

    #[gpui::test]
    fn a_scrollbar_beside_the_gutter_stays_at_the_outer_edge(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"x\n".repeat(50), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let paddings = Edges {
                top: px(2.),
                right: px(3.),
                bottom: px(5.),
                left: px(7.),
            };
            editor.update(cx, |state, _| state.set_editor_paddings(paddings));
            for (gutter, scrollbar) in [
                (Side::Left, ScrollbarPlacement::BottomLeft),
                (Side::Right, ScrollbarPlacement::BottomLeft),
                (Side::Right, ScrollbarPlacement::BottomRight),
            ] {
                editor.update(cx, |state, cx| {
                    state.set_gutter_side(gutter, cx);
                    state.set_scrollbar_placement(scrollbar, cx);
                });
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let input_bounds = state.input_bounds;
                let viewport = state.editor_scrollbar_snapshot.get().unwrap().layout.bounds;
                assert_eq!(
                    viewport.right(),
                    input_bounds.right() + paddings.right,
                    "{gutter:?} gutter, {scrollbar:?} scrollbar"
                );
                let left = if scrollbar.is_left() {
                    input_bounds.left() - paddings.left
                } else {
                    input_bounds.left()
                };
                assert_eq!(
                    viewport.left(),
                    left,
                    "{gutter:?} gutter, {scrollbar:?} scrollbar"
                );
            }
        });
    }

    #[gpui::test]
    fn the_text_keeps_clear_of_a_scrollbar_on_the_left(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"word ".repeat(40), true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_editor_paddings(Edges {
                    top: px(4.),
                    right: px(10.),
                    bottom: px(4.),
                    left: px(6.),
                });
                state.set_gutter_side(Side::Right, cx);
                state.set_scrollbar_placement(ScrollbarPlacement::BottomLeft, cx);
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let input_bounds = state.input_bounds;
            let scrollbar = state.editor_scrollbar_snapshot.get().unwrap().layout.bounds;

            assert!(
                input_bounds.left() + layout.text_origin_x >= scrollbar.left() + Scrollbar::width(),
                "the text starts under the scrollbar"
            );
            assert_eq!(
                layout.gutter_origin_x,
                input_bounds.size.width - layout.line_number_width
            );
            assert_eq!(
                layout.text_origin_x + layout.text_width,
                layout.gutter_origin_x
            );
            assert_eq!(layout.wrap_width, Some(layout.text_width - RIGHT_MARGIN));
        });
    }

    #[gpui::test]
    fn the_text_keeps_clear_of_the_whole_track_of_a_scrollbar_on_the_left(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"word\n".repeat(40), true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for track_width in [None, Some(px(24.))] {
            let in_text = cx.update(|window, cx| {
                Theme::global_mut(cx).scrollbar = ScrollbarTheme::new()
                    .with_mode(ScrollbarMode::Always)
                    .with_styles(
                        ScrollbarStyles::default().when_some(track_width, |styles, width| {
                            styles.track(|track| track.width(width))
                        }),
                    );
                editor.update(cx, |state, cx| {
                    state.set_gutter_side(Side::Right, cx);
                    state.set_scrollbar_placement(ScrollbarPlacement::BottomLeft, cx);
                    state.set_selected_range(4..4, cx);
                });
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                let input_bounds = state.input_bounds;
                let scrollbar = state.editor_scrollbar_snapshot.get().unwrap().layout.bounds;

                assert_eq!(scrollbar.left(), input_bounds.left());
                assert!(
                    layout.text_origin_x >= track_width.unwrap_or(Scrollbar::width()),
                    "{track_width:?} track: the text starts under the scrollbar"
                );
                input_bounds.origin + point(layout.text_origin_x + px(1.), layout.line_height * 0.5)
            });

            cx.simulate_click(in_text, gpui::Modifiers::default());
            editor.read_with(&cx, |state, _| {
                assert_eq!(state.selected_range(), 0..0, "{track_width:?} track");
            });
        }
    }

    #[gpui::test]
    fn a_click_lands_in_the_text_beside_a_gutter_on_either_side(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "abcdef\nab", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for (side, gutter_click) in [(Side::Left, 7), (Side::Right, 9)] {
            let (in_text, in_gutter) = cx.update(|window, cx| {
                editor.update(cx, |state, cx| {
                    state.set_gutter_side(side, cx);
                    state.set_selected_range(0..0, cx);
                });
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                let input_bounds = state.input_bounds;
                let x = layout.lines[0]
                    .position_for_index(3, layout, false)
                    .unwrap()
                    .x;
                (
                    input_bounds.origin + point(layout.text_origin_x + x, layout.line_height * 0.5),
                    input_bounds.origin
                        + point(
                            layout.gutter_origin_x + layout.line_number_width.half(),
                            layout.line_height * 1.5,
                        ),
                )
            });

            cx.simulate_click(in_text, gpui::Modifiers::default());
            editor.read_with(&cx, |state, _| {
                assert_eq!(state.selected_range(), 3..3, "{side:?} gutter");
            });

            cx.simulate_click(in_gutter, gpui::Modifiers::default());
            editor.read_with(&cx, |state, _| {
                assert_eq!(
                    state.selected_range(),
                    gutter_click..gutter_click,
                    "{side:?} gutter"
                );
            });
        }
    }

    #[gpui::test]
    fn the_caret_and_the_ime_bounds_follow_the_text_beside_a_right_gutter(cx: &mut TestAppContext) {
        let text = "wide ".repeat(80);
        let (editor, window) = decoration_editor(cx, &format!("abcdef\n{text}"), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_gutter_side(Side::Right, cx);
                state.focus(window, cx);
                state.set_selected_range(3..3, cx);
            });
            window.draw(cx).clear(cx);
            let (layout, bounds, input_bounds) = {
                let state = editor.read(cx);
                (
                    state.last_layout.clone().unwrap(),
                    state.last_bounds.unwrap(),
                    state.input_bounds,
                )
            };
            let x = layout.lines[0]
                .position_for_index(3, &layout, false)
                .unwrap()
                .x;
            assert_eq!(
                layout.cursor_bounds.unwrap().left(),
                input_bounds.left() + x
            );
            let ime = editor
                .update(cx, |state, cx| {
                    state.bounds_for_range(3..4, bounds, window, cx)
                })
                .unwrap();
            assert_eq!(ime.left(), input_bounds.left() + x);
            let range = editor.read(cx).range_to_bounds(&(3..4)).unwrap();
            assert_eq!(range.left(), input_bounds.left() + x);

            editor.update(cx, |state, cx| {
                let end = state.text.len();
                state.set_selected_range(end..end, cx);
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let caret = layout.cursor_bounds.unwrap();
            assert!(state.scroll_handle.offset().x < px(0.));
            assert!(caret.right() <= input_bounds.left() + layout.gutter_origin_x);
            assert!(
                caret.left() > input_bounds.left() + layout.gutter_origin_x - RIGHT_MARGIN * 2.
            );
        });
    }

    #[gpui::test]
    fn a_tab_indicator_is_clipped_to_its_tab(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
            let state = cx.new(|cx| {
                EditorState::new(window, cx)
                    .show_whitespaces(true)
                    .tab_size(crate::input::TabSize {
                        tab_size: 2,
                        hard_tabs: true,
                    })
                    .default_value("a\tb\nname\tvalue")
            });
            editor = Some(state.clone());
            DecorationHarness(state, None)
        });
        let editor = editor.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            for (line, tab_ix) in [(0, 1), (1, 4)] {
                let line_layout = &layout.lines[line];
                let wrapped = &line_layout.wrapped_lines[0];
                let (_, x, width) = line_layout
                    .whitespace_chars
                    .iter()
                    .copied()
                    .find(|(_, _, width)| width.is_some())
                    .expect("the tab is marked");
                let width = width.unwrap();
                assert_eq!(x, wrapped.x_for_index(tab_ix));
                assert!(width > px(0.));
                assert_eq!(
                    x + width,
                    wrapped.x_for_index(tab_ix + 1),
                    "the indicator on line {line} ends where the next character starts"
                );
            }
        });
    }

    #[gpui::test]
    fn text_origin_offset_tracks_rendered_gutter_and_scrolling(cx: &mut TestAppContext) {
        let line = format!("{}\n", "source text ".repeat(20));
        let text = line.repeat(80);
        cx.update(crate::init);
        cx.open_window(size(px(240.), px(140.)), |window, cx| {
            let _editor = cx.new(|cx| {
                let state = EditorState::new(window, cx);
                assert_eq!(state.text_origin_offset(), None);
                state
            });
            gpui::EmptyView
        });
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_scroll_bounce(false, cx);
                state.set_editor_paddings(Edges {
                    left: px(11.),
                    ..Default::default()
                });
            });

            for font_size in [14., 18., 24.] {
                window.set_rem_size(px(font_size));
                for (numbers, folding) in
                    [(false, false), (true, false), (true, true), (false, false)]
                {
                    editor.update(cx, |state, cx| {
                        state.set_line_number(numbers, window, cx);
                        state.set_folding(folding, window, cx);
                        state.set_scroll_offset(Point::default(), cx);
                    });
                    window.draw(cx).clear(cx);
                    window.draw(cx).clear(cx);
                    let state = editor.read(cx);
                    let offset = state.text_origin_offset().unwrap();
                    let first = state.range_to_bounds(&(0..3)).unwrap();
                    assert!(
                        (first.origin.x - state.input_bounds().left() - offset).abs() < px(0.001)
                    );
                    assert!(first.size.width > px(0.));
                    if numbers || folding {
                        assert!(offset > LINE_NUMBER_RIGHT_MARGIN);
                    } else {
                        assert_eq!(offset, LINE_NUMBER_RIGHT_MARGIN);
                    }

                    let height = state.line_height().unwrap();
                    editor.update(cx, |state, cx| {
                        state.set_scroll_offset(point(px(-25.), -height * 10.), cx);
                    });
                    window.draw(cx).clear(cx);
                    window.draw(cx).clear(cx);
                    let state = editor.read(cx);
                    assert!(state.scroll_offset().x < px(0.));
                    assert!(state.scroll_offset().y < px(0.));
                    assert_eq!(state.text_origin_offset(), Some(offset));
                    let row = state.visible_row_range().unwrap().start;
                    assert!(row > 0);
                    let start = row * line.len();
                    let visible = state.range_to_bounds(&(start..start + 3)).unwrap();
                    // Screen coordinates use f32; allow only subpixel roundoff.
                    assert!(
                        (visible.origin.x
                            - (state.input_bounds().left() + offset + state.scroll_offset().x))
                            .abs()
                            < px(0.001)
                    );
                    // Subtracting scrolled f32 coordinates can round differently.
                    assert!((visible.size.width - first.size.width).abs() < px(0.001));
                }
            }

            let without = editor.read(cx).text_origin_offset().unwrap();
            let collection = editor.update(cx, |state, cx| {
                state.create_gutter_decorations_collection(Vec::new(), cx)
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let with = state.text_origin_offset().unwrap();
            assert!(
                with > without,
                "decoration lanes contribute to the text origin"
            );
            let row = state.visible_row_range().unwrap().start;
            let start = row * line.len();
            assert!(
                (state.range_to_bounds(&(start..start + 3)).unwrap().origin.x
                    - (state.input_bounds().left() + with + state.scroll_offset().x))
                    .abs()
                    < px(0.001)
            );
            collection.dispose(cx);
            window.draw(cx).clear(cx);
            assert_eq!(editor.read(cx).text_origin_offset(), Some(without));
        });
    }

    /// A list as tall as the window, whose second item is an input that
    /// starts 180 px down, so its bottom is cut off by the window's edge.
    struct RevealHarness {
        input: Entity<crate::input::InputState>,
        list: ListState,
        show_input: bool,
    }

    impl Render for RevealHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let input = self.input.clone();
            let show_input = self.show_input;
            list(self.list.clone(), move |ix, _, _| {
                if ix == 0 {
                    div().h(px(180.)).into_any_element()
                } else {
                    div()
                        .when(show_input, |this| this.child(input.clone()))
                        .into_any_element()
                }
            })
            .size_full()
        }
    }

    #[gpui::test]
    fn focused_input_asks_its_scroll_container_to_reveal_it(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let list_state = ListState::new(2, ListAlignment::Top, px(0.));
        let mut input = None;
        let window = cx.open_window(size(px(240.), px(200.)), |window, cx| {
            let state = cx.new(|cx| crate::input::InputState::new(window, cx));
            input = Some(state.clone());
            RevealHarness {
                input: state,
                list: list_state.clone(),
                show_input: true,
            }
        });
        let input = input.unwrap();
        let view = window.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        let revealed = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let bounds = input.read(cx).input_bounds();
                bounds.top() >= px(0.) && bounds.bottom() <= window.viewport_size().height
            })
        };
        let at_top = || {
            list_state.logical_scroll_top().item_ix == 0
                && list_state.logical_scroll_top().offset_in_item == px(0.)
        };

        draw(&mut cx);
        assert!(at_top());
        assert!(!revealed(&mut cx));

        // Gaining focus reveals the input.
        cx.update(|window, cx| input.update(cx, |state, cx| state.focus(window, cx)));
        draw(&mut cx);
        draw(&mut cx);
        assert!(!at_top());
        assert!(revealed(&mut cx));

        // Scrolling away while focused is left alone.
        list_state.scroll_to(ListOffset::default());
        draw(&mut cx);
        draw(&mut cx);
        assert!(at_top());

        // An input that stops being drawn while the window's focus stays with
        // it, as an item scrolled out of a virtual list does, has not lost
        // the focus to anything. Drawn again, it does not ask again.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.show_input = false;
                cx.notify();
            });
        });
        draw(&mut cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.show_input = true;
                cx.notify();
            });
        });
        draw(&mut cx);
        draw(&mut cx);
        assert!(at_top());

        // A temporarily unmounted input does not prepaint while unfocused.
        // Its blur event must still reset the reveal cache before remounting.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.show_input = false;
                window.blur(cx);
                cx.notify();
            });
        });
        draw(&mut cx);
        input.read_with(&cx, |state, _| assert!(state.revealed_viewport.is_none()));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.show_input = true;
                input.update(cx, |state, cx| state.focus(window, cx));
                cx.notify();
            });
        });
        draw(&mut cx);
        draw(&mut cx);
        assert!(!at_top());
        assert!(revealed(&mut cx));

        list_state.scroll_to(ListOffset::default());
        draw(&mut cx);
        draw(&mut cx);
        assert!(at_top());

        // A smaller visible area (an on-screen keyboard) reveals it again.
        cx.simulate_resize(size(px(240.), px(195.)));
        draw(&mut cx);
        draw(&mut cx);
        assert!(!at_top());
        assert!(revealed(&mut cx));
    }

    struct TextareaHarness(Entity<crate::input::TextareaState>);

    #[gpui::test]
    fn scroll_bounce_keeps_the_scrollbar_viewport_fixed(cx: &mut TestAppContext) {
        let text = (0..60)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let viewport = editor
                .read(cx)
                .editor_scrollbar_snapshot
                .get()
                .unwrap()
                .layout
                .bounds;
            let text_origin = editor.read(cx).last_bounds.unwrap().origin;
            editor.update(cx, |state, cx| {
                state.set_scroll_bounce(true, cx);
                state.on_scroll_wheel(
                    &gpui::ScrollEvent {
                        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(60.))),
                        touch_phase: gpui::TouchPhase::Started,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let stretch = state.overscroll.offset();
            assert!(stretch > 0.);
            assert_eq!(
                state.editor_scrollbar_snapshot.get().unwrap().layout.bounds,
                viewport
            );
            assert_eq!(
                state.last_bounds.unwrap().origin.y,
                text_origin.y + px(stretch)
            );
        });
    }

    /// A scrollbar supplied through `set_scrollbar_renderer` gets the editor's own
    /// scroll range through the standard ScrollbarHandle contract, so a
    /// scrollbar can drag to the same end as wheel scrolling.
    #[gpui::test]
    fn scrollbar_renderer_receives_the_editors_scroll_range(cx: &mut TestAppContext) {
        use crate::ScrollbarHandle as _;

        let text = (0..60)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (editor, window) = decoration_editor(cx, &text, true);
        let presented = std::rc::Rc::new(std::cell::RefCell::new(None));
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_scroll_bounce(false, cx);
                state.set_editor_paddings(Edges {
                    top: px(10.),
                    bottom: px(10.),
                    ..Default::default()
                });
                let presented = presented.clone();
                state.set_scrollbar_renderer(Some(std::rc::Rc::new(move |context, _, _| {
                    *presented.borrow_mut() = Some(context.clone());
                    Scrollbar::vertical(&context)
                        .mode(crate::ScrollbarMode::Always)
                        .into_any_element()
                })));
            });
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                state.on_scroll_wheel(
                    &gpui::ScrollEvent {
                        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-10_000.))),
                        touch_phase: gpui::TouchPhase::Moved,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            });
            window.draw(cx).clear(cx);
        });

        let context = presented.borrow().clone().unwrap();
        let track = context.viewport_bounds();
        let wheel_end = context.offset();
        assert!(wheel_end.y < px(0.));
        assert_eq!(
            track.size.height - context.scroll_viewport_size().height,
            px(20.)
        );
        cx.update(|window, cx| {
            context.set_offset(Point::default());
            window.refresh();
            window.draw(cx).clear(cx);
        });

        let grab = point(track.right() - px(5.), track.top() + px(10.));
        let end = point(grab.x, track.bottom() - px(1.));
        cx.simulate_mouse_down(grab, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_move(
            end,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::default());

        assert_eq!(
            editor.read_with(&cx, |state, _| state.scroll_offset()),
            wheel_end
        );
        assert_eq!(
            context.content_size().height - track.size.height,
            -wheel_end.y
        );
    }

    impl Render for TextareaHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// A textarea 100 px down a taller bouncing scroll area.
    struct NestedTextarea(Entity<crate::input::TextareaState>, gpui::ScrollHandle);
    use gpui::StatefulInteractiveElement as _;

    impl Render for NestedTextarea {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::ScrollBounce::new(
                "outer",
                &self.1,
                div()
                    .id("outer-viewport")
                    .w(px(240.))
                    .h(px(300.))
                    .overflow_y_scroll()
                    .track_scroll(&self.1)
                    .child(div().h(px(100.)))
                    .child(div().h(px(120.)).child(self.0.clone()))
                    .child(div().h(px(600.))),
            )
            .enabled(true)
        }
    }

    #[gpui::test]
    fn a_textarea_keeps_its_scroll_from_the_area_around_it(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = (1..=40)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let outer = gpui::ScrollHandle::new();
        let mut textarea = None;
        let window = cx.open_window(size(px(240.), px(400.)), |window, cx| {
            let state =
                cx.new(|cx| crate::input::TextareaState::new(window, cx).default_value(text));
            textarea = Some(state.clone());
            NestedTextarea(state, outer.clone())
        });
        let textarea = textarea.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let swipe = |cx: &mut VisualTestContext, y: f32| {
            cx.simulate_event(gpui::ScrollEvent {
                position: point(px(100.), px(y)),
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
                touch_phase: gpui::TouchPhase::Moved,
                ..Default::default()
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        swipe(&mut cx, 160.);
        let scrolled = cx.update(|_, cx| textarea.read(cx).scroll_handle.offset().y);
        assert!(scrolled < px(0.), "the textarea scrolls");
        assert_eq!(outer.offset().y, px(0.), "the area around it does not");
        swipe(&mut cx, 40.);
        assert_eq!(outer.offset().y, px(-40.), "outside the textarea it does");
    }

    /// A textarea 100 px down a taller plain scroll area.
    struct PlainNestedTextarea(Entity<crate::input::TextareaState>, gpui::ScrollHandle);

    impl Render for PlainNestedTextarea {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("outer-viewport")
                .w(px(240.))
                .h(px(300.))
                .overflow_y_scroll()
                .track_scroll(&self.1)
                .child(div().h(px(100.)))
                .child(div().h(px(120.)).child(self.0.clone()))
                .child(div().h(px(600.)))
        }
    }

    fn nested_textarea<R: Render>(
        cx: &mut TestAppContext,
        bounce: bool,
        root: impl FnOnce(Entity<crate::input::TextareaState>, gpui::ScrollHandle) -> R,
    ) -> (
        Entity<crate::input::TextareaState>,
        gpui::ScrollHandle,
        VisualTestContext,
    ) {
        cx.update(crate::init);
        let text = (1..=40)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let outer = gpui::ScrollHandle::new();
        let mut textarea = None;
        let window = cx.open_window(size(px(240.), px(400.)), |window, cx| {
            let state = cx.new(|cx| {
                crate::input::TextareaState::new(window, cx)
                    .scroll_bounce(bounce)
                    .default_value(text)
            });
            textarea = Some(state.clone());
            root(state, outer.clone())
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (textarea.unwrap(), outer, cx)
    }

    fn swipe_at_textarea(cx: &mut VisualTestContext, dy: f32, touch_phase: gpui::TouchPhase) {
        cx.simulate_event(gpui::ScrollEvent {
            position: point(px(100.), px(160.)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
            touch_phase,
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn a_textarea_at_its_end_lets_the_wheel_scroll_the_area_around_it(cx: &mut TestAppContext) {
        let (textarea, outer, mut cx) = nested_textarea(cx, false, PlainNestedTextarea);
        swipe_at_textarea(&mut cx, -40., gpui::TouchPhase::Moved);
        let scrolled = cx.update(|_, cx| textarea.read(cx).scroll_handle.offset().y);
        assert!(scrolled < px(0.), "the textarea scrolls first");
        assert_eq!(outer.offset().y, px(0.), "the area around it does not");
        // Until the area around it moves, so the textarea stays under the
        // pointer.
        for _ in 0..40 {
            swipe_at_textarea(&mut cx, -40., gpui::TouchPhase::Moved);
            if outer.offset().y < px(0.) {
                break;
            }
        }
        assert!(
            outer.offset().y < px(0.),
            "at its end the area around it scrolls: {:?}",
            outer.offset().y
        );
        let end = cx.update(|_, cx| textarea.read(cx).scroll_handle.offset().y);
        let outer_end = outer.offset().y;
        swipe_at_textarea(&mut cx, 40., gpui::TouchPhase::Moved);
        let back = cx.update(|_, cx| textarea.read(cx).scroll_handle.offset().y);
        assert!(back > end, "scrolling back moves the textarea again");
        assert_eq!(outer.offset().y, outer_end, "and not the area around it");
    }

    #[gpui::test]
    fn a_textarea_at_its_end_lets_the_wheel_scroll_a_bouncing_area_around_it(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let text = (1..=40)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let outer = gpui::ScrollHandle::new();
        let window = cx.open_window(size(px(240.), px(400.)), |window, cx| {
            let state =
                cx.new(|cx| crate::input::TextareaState::new(window, cx).default_value(text));
            NestedTextarea(state, outer.clone())
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for _ in 0..40 {
            cx.simulate_event(gpui::ScrollEvent {
                position: point(px(100.), px(160.)),
                delta: gpui::ScrollDelta::Lines(point(0., -3.)),
                ..Default::default()
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert!(
            outer.offset().y < px(0.),
            "at its end the area around it scrolls: {:?}",
            outer.offset().y
        );
    }

    #[gpui::test]
    fn a_bouncing_textarea_keeps_its_gesture_and_hands_on_the_next(cx: &mut TestAppContext) {
        use gpui::TouchPhase::{Ended, Moved, Started};
        let (textarea, outer, mut cx) = nested_textarea(cx, true, NestedTextarea);
        swipe_at_textarea(&mut cx, -40., Started);
        for _ in 0..40 {
            swipe_at_textarea(&mut cx, -40., Moved);
        }
        let (end, stretch) = cx.update(|_, cx| {
            let state = textarea.read(cx);
            (state.scroll_handle.offset().y, state.overscroll.offset())
        });
        assert!(end < px(0.), "the textarea scrolled to its end");
        assert!(stretch < 0., "the rest of the gesture stretched its edge");
        assert_eq!(outer.offset().y, px(0.), "the area around it kept still");

        swipe_at_textarea(&mut cx, 0., Ended);
        for _ in 0..120 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let stretch = cx.update(|_, cx| textarea.read(cx).overscroll.offset());
        assert_eq!(stretch, 0., "the edge sprang back");

        swipe_at_textarea(&mut cx, -40., Started);
        swipe_at_textarea(&mut cx, -40., Moved);
        assert!(
            outer.offset().y < px(0.),
            "a new gesture from the end scrolls the area around it: {:?}",
            outer.offset().y
        );
        let stretch = cx.update(|_, cx| textarea.read(cx).overscroll.offset());
        assert_eq!(stretch, 0., "and does not stretch the textarea");
    }

    #[gpui::test]
    fn set_scroll_offset_past_the_end_is_clamped(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let text = (1..=40)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut textarea = None;
        let window = cx.open_window(size(px(240.), px(400.)), |window, cx| {
            let state =
                cx.new(|cx| crate::input::TextareaState::new(window, cx).default_value(text));
            textarea = Some(state.clone());
            TextareaHarness(state)
        });
        let textarea = textarea.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            textarea.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(-10_000.)), cx)
            });
            window.draw(cx).clear(cx);

            let state = textarea.read(cx);
            let painted = state
                .editor_scrollbar_snapshot
                .get()
                .unwrap()
                .cursor_scroll_offset;
            let furthest = (state.input_bounds.size.height - state.scroll_size.height).min(px(0.));
            assert!(furthest < px(0.));
            assert_eq!(painted.y, furthest);

            let layout = state.last_layout.as_ref().unwrap();
            let rows = viewport_visible_lines(state.input_bounds.size.height, layout.line_height);
            assert!(layout.visible_range.len() >= rows);
        });
    }

    #[gpui::test]
    fn set_scroll_offset_past_the_end_is_clamped_in_a_code_editor(cx: &mut TestAppContext) {
        let text = (1..=40)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(-10_000.)), cx)
            });
            window.draw(cx).clear(cx);

            let state = editor.read(cx);
            let painted = state
                .editor_scrollbar_snapshot
                .get()
                .unwrap()
                .cursor_scroll_offset;
            // The furthest offset includes the room below the last line.
            let furthest = state.input_bounds.size.height - state.scroll_size.height;
            assert!(-furthest > state.input_bounds.size.height);
            assert_eq!(painted.y, furthest);
        });
    }

    #[gpui::test]
    fn scrolling_to_the_end_after_folding_keeps_the_last_line_in_view(cx: &mut TestAppContext) {
        let text = (0..80)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                state.set_scroll_beyond_last_line(Some(0), window, cx);
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 61)], cx);
                assert!(state.set_folded(0, true, cx));
                state.set_scroll_offset(point(px(0.), px(-10_000.)), cx);
            });
            window.draw(cx).clear(cx);

            let state = editor.read(cx);
            let line_height = state.last_layout.as_ref().unwrap().line_height;
            assert_eq!(state.scroll_size.height, line_height * 20);
            let last_row = state.row_bounds(79).expect("last line is laid out");
            assert!(state.input_bounds.contains(&last_row.center()));
        });
    }

    /// Underlines the hints in their own color, so that a test can read the color they are painted
    /// in. The text of the editor does not take the underline.
    struct UnderlinedHarness(Entity<EditorState>);

    impl Render for UnderlinedHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().underline().child(Editor::new(&self.0))
        }
    }

    /// Two hints that say `42`, after the words of `alpha beta`. The one marked in its `data` has
    /// a color of its own.
    struct Values {
        color: std::cell::Cell<Hsla>,
        marked: std::cell::Cell<usize>,
        requests: std::cell::Cell<usize>,
        /// The columns of the hints it was asked to color.
        asked_about: std::cell::RefCell<BTreeSet<u32>>,
    }

    impl Values {
        fn new(color: Hsla) -> Rc<Self> {
            Rc::new(Self {
                color: color.into(),
                marked: 0.into(),
                requests: 0.into(),
                asked_about: Default::default(),
            })
        }
    }

    impl crate::input::InlayHintProvider for Values {
        fn inlay_hints(
            &self,
            text: &Rope,
            _: Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> gpui::Task<anyhow::Result<Vec<lsp_types::InlayHint>>> {
            self.requests.set(self.requests.get() + 1);
            let ends = [text.len() - " beta".len(), text.len()];
            let hints = ends.into_iter().enumerate().map(|(ix, end)| {
                let is_marked = self.marked.get() == ix;
                lsp_types::InlayHint {
                    position: text.offset_to_position(end),
                    label: lsp_types::InlayHintLabel::String("42".into()),
                    kind: None,
                    text_edits: None,
                    tooltip: None,
                    padding_left: Some(true),
                    padding_right: None,
                    data: Some(is_marked.into()),
                }
            });
            gpui::Task::ready(Ok(hints.collect()))
        }

        fn inlay_hint_color(&self, hint: &lsp_types::InlayHint, _: &App) -> Option<Hsla> {
            self.asked_about
                .borrow_mut()
                .insert(hint.position.character);
            (hint.data == Some(true.into())).then(|| self.color.get())
        }
    }

    fn values_editor(
        cx: &mut TestAppContext,
        provider: Rc<Values>,
    ) -> (Entity<EditorState>, VisualTestContext) {
        cx.update(crate::init);
        let mut editor = None;
        let window = cx.open_window(size(px(400.), px(140.)), |window, cx| {
            let state = cx.new(|cx| {
                let mut state = EditorState::new(window, cx)
                    .line_number(false)
                    .default_value("alpha beta");
                state.lsp_mut().inlay_hint_provider = Some(provider);
                state
            });
            editor = Some(state.clone());
            UnderlinedHarness(state)
        });
        (
            editor.unwrap(),
            VisualTestContext::from_window(window.into(), cx),
        )
    }

    /// The colors of the two hints in the last frame. It draws no frame of its own, so a change
    /// that does not ask for one is not seen.
    fn painted_hint_colors(cx: &mut VisualTestContext) -> [Hsla; 2] {
        let mut underlines = cx.update(|window, _| window.painted_underlines());
        underlines.sort_by(|a, b| a.bounds.origin.x.0.total_cmp(&b.bounds.origin.x.0));
        let [first, second] = underlines.as_slice() else {
            panic!("expected two hints, got: {underlines:?}");
        };
        [first.color, second.color]
    }

    /// Lets the request of the last frame run and its answer arrive.
    fn answer_inlay_hints(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn inlay_hints_take_the_color_of_their_provider(cx: &mut TestAppContext) {
        let provider = Values::new(gpui::green());
        let (editor, mut cx) = values_editor(cx, provider.clone());
        let cx = &mut cx;
        let muted = editor.read_with(cx, |state, _| state.editor_style.muted_foreground);
        assert_ne!(muted, gpui::green());
        answer_inlay_hints(cx);
        assert_eq!(painted_hint_colors(cx), [gpui::green(), muted]);

        // A redraw is enough for another color.
        let requests = provider.requests.get();
        provider.color.set(gpui::blue());
        editor.update(cx, |_, cx| cx.notify());
        assert_eq!(painted_hint_colors(cx), [gpui::blue(), muted]);

        editor.update(cx, |state, cx| state.set_disabled(true, cx));
        assert_eq!(
            painted_hint_colors(cx),
            [gpui::blue(), muted].map(|color| color.opacity(0.5))
        );
        editor.update(cx, |state, cx| state.set_disabled(false, cx));
        answer_inlay_hints(cx);
        assert_eq!(painted_hint_colors(cx), [gpui::blue(), muted]);
        assert_eq!(provider.requests.get(), requests);

        // Every answer is drawn, also one that is the same as the last.
        editor.update(cx, |state, cx| state.refresh(cx));
        provider.color.set(gpui::green());
        answer_inlay_hints(cx);
        assert_eq!(painted_hint_colors(cx), [gpui::green(), muted]);

        // Only `data` changes here, not what the hints say.
        provider.marked.set(1);
        editor.update(cx, |state, cx| state.refresh(cx));
        answer_inlay_hints(cx);
        assert_eq!(painted_hint_colors(cx), [muted, gpui::green()]);
    }

    #[gpui::test]
    fn a_provider_colors_only_the_hints_of_its_own_last_answer(cx: &mut TestAppContext) {
        let first = Values::new(gpui::green());
        let (editor, mut cx) = values_editor(cx, first.clone());
        let cx = &mut cx;
        let muted = editor.read_with(cx, |state, _| state.editor_style.muted_foreground);
        answer_inlay_hints(cx);
        assert_eq!(painted_hint_colors(cx), [gpui::green(), muted]);
        assert_eq!(first.asked_about.take(), BTreeSet::from([5, 10]));

        // Until the answer to an edit, the provider is asked about the hints of the last one. They
        // moved with the text, but have the positions that it gave them.
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.replace_text_in_range(Some(0..0), "x", window, cx)
            })
        });
        let offsets = editor.read_with(cx, |state, _| {
            let inlays = &state.extras.lsp.inlay_hints.inlays;
            [inlays[0].offset, inlays[1].offset]
        });
        assert_eq!(offsets, [6, 11]);
        assert_eq!(painted_hint_colors(cx), [gpui::green(), muted]);
        assert_eq!(first.asked_about.take(), BTreeSet::from([5, 10]));

        let second = Values::new(gpui::blue());
        editor.update(cx, |state, cx| {
            state.lsp_mut().inlay_hint_provider = Some(second.clone());
            state.refresh(cx);
        });
        assert_eq!(painted_hint_colors(cx), [muted, muted]);
        assert!(second.asked_about.borrow().is_empty(), "not its answer");
        answer_inlay_hints(cx);
        assert_eq!(painted_hint_colors(cx), [gpui::blue(), muted]);
        assert_eq!(second.asked_about.take(), BTreeSet::from([6, 11]));

        // Nobody is asked about hints that outlive their provider.
        editor.update(cx, |state, cx| {
            state.lsp_mut().inlay_hint_provider = None;
            state.refresh(cx);
        });
        assert_eq!(painted_hint_colors(cx), [muted, muted]);
        for provider in [first, second] {
            assert!(provider.asked_about.borrow().is_empty());
        }
    }

    #[gpui::test]
    fn selection_paths_follow_the_input_and_its_menu_focus(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "alpha beta", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let menu_focus = cx.focus_handle();
            let other_focus = cx.focus_handle();
            editor.update(cx, |state, cx| {
                state.set_selected_range(0..5, cx);
                state.focus(window, cx);
            });

            let selection_paths = |window: &mut Window, cx: &mut App| {
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.clone().unwrap();
                let mut bounds = state.input_bounds;
                TextElement::new(editor.clone()).layout_selections(&layout, &mut bounds, window, cx)
            };
            let focused_paths = selection_paths(window, cx).len();
            assert!(focused_paths > 0);

            editor.update(cx, |state, cx| {
                state.set_selection_focus(Some(menu_focus.clone()), cx);
            });
            menu_focus.focus(window, cx);
            assert!(!editor.read(cx).focus_handle.is_focused(window));
            assert_eq!(selection_paths(window, cx).len(), focused_paths);
            // The opening frame can still use the input's old focus. Check
            // another frame with the menu already focused as well.
            assert_eq!(selection_paths(window, cx).len(), focused_paths);

            other_focus.focus(window, cx);
            assert!(selection_paths(window, cx).is_empty());
            assert_eq!(editor.read(cx).selected_range(), 0..5);

            menu_focus.focus(window, cx);
            editor.update(cx, |state, cx| state.set_selection_focus(None, cx));
            assert!(selection_paths(window, cx).is_empty());
            editor.update(cx, |state, cx| state.focus(window, cx));
            assert_eq!(selection_paths(window, cx).len(), focused_paths);

            // Retaining the input must not keep a removed menu alive.
            let weak_menu = menu_focus.downgrade();
            editor.update(cx, |state, cx| {
                state.set_selection_focus(Some(menu_focus.clone()), cx);
            });
            menu_focus.focus(window, cx);
            drop(menu_focus);
            assert!(weak_menu.upgrade().is_none());
            assert!(selection_paths(window, cx).is_empty());
        });
    }

    #[derive(Clone, Default)]
    struct ActiveLineNumbers(Rc<std::cell::RefCell<Vec<usize>>>);

    impl EditorLineNumberRenderer for ActiveLineNumbers {
        fn measure_line_numbers(
            &self,
            digit_count: usize,
            body_style: &TextStyle,
            window: &Window,
        ) -> (Pixels, Pixels) {
            ().measure_line_numbers(digit_count, body_style, window)
        }

        fn shape_line_number(
            &self,
            number: usize,
            is_active: bool,
            body_style: &TextStyle,
            window: &Window,
            cx: &App,
        ) -> ShapedLine {
            if is_active {
                self.0.borrow_mut().push(number);
            }
            ().shape_line_number(number, is_active, body_style, window, cx)
        }
    }

    struct ActiveLineHarness(Entity<EditorState>, ActiveLineNumbers);

    impl Render for ActiveLineHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(Editor::new(&self.0).with_line_number_renderer(self.1.clone()))
        }
    }

    #[gpui::test]
    fn active_line_follows_the_input_and_its_menu_focus(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for only_when_focused in [false, true] {
            let numbers = ActiveLineNumbers::default();
            let mut editor = None;
            let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
                let state = cx.new(|cx| {
                    EditorState::new(window, cx)
                        .active_line_only_when_focused(only_when_focused)
                        .default_value("one\ntwo\nthree")
                });
                editor = Some(state.clone());
                ActiveLineHarness(state, numbers.clone())
            });
            let editor = editor.unwrap();
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, cx| {
                let menu_focus = cx.focus_handle();
                let other_focus = cx.focus_handle();
                let active = |window: &mut Window, cx: &mut App| {
                    window.draw(cx).clear(cx);
                    numbers.0.borrow_mut().clear();
                    window.draw(cx).clear(cx);
                    numbers.0.borrow().clone()
                };

                editor.update(cx, |state, cx| {
                    state.set_cursor_position(Position::new(1, 0), window, cx);
                    state.focus(window, cx);
                });
                assert_eq!(active(window, cx), vec![2]);

                other_focus.focus(window, cx);
                let unfocused: Vec<usize> = if only_when_focused { vec![] } else { vec![2] };
                assert_eq!(active(window, cx), unfocused, "{only_when_focused}");

                editor.update(cx, |state, cx| {
                    state.set_selection_focus(Some(menu_focus.clone()), cx);
                });
                menu_focus.focus(window, cx);
                assert_eq!(active(window, cx), vec![2]);

                other_focus.focus(window, cx);
                editor.update(cx, |state, cx| {
                    state.set_active_line_only_when_focused(false, window, cx);
                });
                assert_eq!(active(window, cx), vec![2]);
            });
        }
    }

    /// Paints an input moved by its parent, then counts the views a draw with
    /// nothing else to do builds: a notify during a draw only marks a view
    /// dirty, for the next draw. Only GPUI Fast reuses a clean view.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn an_input_moved_by_its_parent_is_dirty_only_while_focused(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        struct Moved {
            input: Entity<crate::input::InputState>,
            top: Rc<Cell<f32>>,
            width: Rc<Cell<f32>>,
        }

        impl Render for Moved {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().pt(px(self.top.get())).child(
                    div()
                        .w(px(self.width.get()))
                        .child(crate::input::Input::new(&self.input)),
                )
            }
        }

        cx.update(crate::init);
        let (top, width) = (Rc::new(Cell::new(0.)), Rc::new(Cell::new(200.)));
        let mut input = None;
        let window = cx.open_window(size(px(400.), px(300.)), |window, cx| {
            let state = cx.new(|cx| crate::input::InputState::new(window, cx).default_value("a"));
            input = Some(state.clone());
            Moved {
                input: state,
                top: top.clone(),
                width: width.clone(),
            }
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let dirty_after_painting_at = |y: f32, cx: &mut VisualTestContext| {
            top.set(y);
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                let built = window.layout_stats().views_built;
                window.draw(cx).clear(cx);
                window.layout_stats().views_built - built
            })
        };

        for y in [10., 20., 30., 10.] {
            assert_eq!(
                dirty_after_painting_at(y, &mut cx),
                0,
                "moved to {y}, not focused"
            );
        }

        width.set(240.);
        assert_ne!(dirty_after_painting_at(30., &mut cx), 0, "a new size");

        cx.update(|window, cx| input.update(cx, |state, cx| state.focus(window, cx)));
        dirty_after_painting_at(30., &mut cx);
        assert_ne!(dirty_after_painting_at(40., &mut cx), 0, "moved, focused");
    }

    /// A wheel over a list builds the view holding it again, and draws the
    /// page around that view from the last frame. The page was checked before
    /// the view in it painted, so an input in that view writing its layout
    /// while painting would read as a change to what the page read, and the
    /// page would be built again on the next frame. Only GPUI Fast draws a
    /// view around another.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn drawing_an_input_leaves_the_view_around_it_clean(cx: &mut TestAppContext) {
        use gpui::{
            InteractiveElement as _, ScrollDelta, ScrollEvent, StatefulInteractiveElement as _,
        };
        use std::{cell::Cell, rc::Rc};

        struct Form(Entity<crate::input::InputState>);

        impl Render for Form {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(div().w(px(200.)).child(crate::input::Input::new(&self.0)))
                    .child(
                        div()
                            .id("list")
                            .h(px(200.))
                            .overflow_y_scroll()
                            .child(div().h(px(1000.))),
                    )
            }
        }

        struct Page(Entity<Form>, Rc<Cell<usize>>);

        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.1.set(self.1.get() + 1);
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(crate::init);
        let renders = Rc::new(Cell::new(0));
        let window = cx.open_window(size(px(400.), px(300.)), |window, cx| {
            let input = cx.new(|cx| crate::input::InputState::new(window, cx).default_value("a"));
            Page(cx.new(|_| Form(input)), renders.clone())
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        // The input's first layout notifies it, for a second frame.
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }

        let page_renders = renders.get();
        for wheel in 0..3 {
            // A test window draws as soon as the wheel leaves it dirty.
            cx.simulate_event(ScrollEvent {
                position: point(px(100.), px(150.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(-8.))),
                ..Default::default()
            });
            cx.run_until_parked();
            // The next frame, with nothing dirty.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(renders.get(), page_renders, "wheel {wheel}");
        }
    }

    #[gpui::test]
    fn a_focused_input_reports_a_moved_caret_to_the_platform(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "alpha beta", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            // `invalidate_character_coordinates` asks for the caret on the
            // next frame, which is what tells the platform where it is.
            let frame = |window: &mut Window, cx: &mut App| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx)
            };
            frame(window, cx);
            assert_eq!(frame(window, cx), 0, "not focused");
            editor.update(cx, |state, cx| state.focus(window, cx));
            assert_eq!(frame(window, cx), 1, "focused");
            assert_eq!(frame(window, cx), 0, "the caret stands still");
            editor.update(cx, |state, cx| state.set_selected_range(5..5, cx));
            assert_eq!(frame(window, cx), 1, "the caret moved");
            assert_eq!(frame(window, cx), 0, "the caret stands still");

            cx.focus_handle().focus(window, cx);
            assert_eq!(frame(window, cx), 0, "not focused");
            editor.update(cx, |state, cx| state.focus(window, cx));
            assert_eq!(frame(window, cx), 1, "focused again");
        });
    }

    #[gpui::test]
    fn horizontal_scroll_is_clamped_before_text_and_caret_layout(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "short text", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.clone().unwrap();
            let input_bounds = state.input_bounds;
            let scroll_size = input_bounds.size;
            let element = TextElement::new(editor.clone());
            let mut bounds = input_bounds;
            let (baseline, _, _, _) =
                element.layout_cursors(&layout, &mut bounds, scroll_size, false, false, cx);

            // Both a stale offset after deletion and a deferred scroll target must
            // be limited before either text or carets are positioned this frame.
            for deferred in [None, Some(point(px(-80.), px(0.)))] {
                editor.update(cx, |state, _| {
                    state.scroll_handle.set_offset(point(px(-40.), px(0.)));
                    state.deferred_scroll_offset = deferred;
                });
                let mut bounds = input_bounds;
                let (carets, offset, _, _) =
                    element.layout_cursors(&layout, &mut bounds, scroll_size, false, false, cx);
                assert_eq!(offset.x, px(0.));
                assert_eq!(bounds.origin.x, input_bounds.origin.x);
                assert_eq!(carets.len(), baseline.len());
                for (caret, original) in carets.iter().zip(&baseline) {
                    assert_eq!(caret.bounds.origin.x, original.bounds.origin.x);
                }
                editor.update(cx, |state, cx| {
                    state.scroll_size = scroll_size;
                    state.update_scroll_offset(Some(offset), cx);
                    assert_eq!(state.scroll_handle.offset().x, offset.x);
                });
            }
        });
    }

    /// Scroll to the far right and assert the caret at `end` lands inside the
    /// viewport, so the line ending there can be revealed completely.
    fn assert_horizontal_scroll_reaches_line_end(
        editor: &Entity<EditorState>,
        end: usize,
        _window: &mut Window,
        cx: &mut App,
    ) {
        let (layout, input_bounds, scroll_size) = {
            let state = editor.read(cx);
            (
                state.last_layout.clone().expect("layout"),
                state.input_bounds,
                state.scroll_size,
            )
        };

        editor.update(cx, |state, cx| {
            state.set_selected_range(end..end, cx);
            state.deferred_scroll_offset = Some(point(px(-1_000_000.), px(0.)));
        });

        let element = TextElement::new(editor.clone());
        let mut bounds = input_bounds;
        let (carets, offset, _, _) =
            element.layout_cursors(&layout, &mut bounds, scroll_size, false, false, cx);
        let caret = carets.first().expect("a caret").bounds;
        assert!(
            caret.left() <= input_bounds.right() + px(1.),
            "scrolling to the end ({offset:?}) leaves the caret at {caret:?} past {:?}",
            input_bounds.right()
        );
    }

    #[gpui::test]
    fn horizontal_scroll_extent_excludes_placeholder(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let empty_width = editor.read(cx).scroll_size.width;

            for placeholder in ["W".repeat(300), "Short hint".to_string()] {
                editor.update(cx, |state, cx| {
                    state.set_placeholder(placeholder, window, cx);
                });
                window.draw(cx).clear(cx);
                assert_eq!(
                    editor.read(cx).scroll_size.width,
                    empty_width,
                    "placeholder must not create horizontal scrollable content"
                );
            }
        });
    }

    #[gpui::test]
    fn horizontal_scroll_extent_covers_the_widest_laid_out_line(cx: &mut TestAppContext) {
        // The first line is longest by bytes, but the second renders wider.
        let narrow = format!("e{}", "\u{301}".repeat(200));
        let wide = "W".repeat(300);
        let text = format!("{narrow}\n{wide}");
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_horizontal_scroll_reaches_line_end(&editor, text.len(), window, cx);

            // Editing the wider line invalidates the cached measurement.
            let wider = "W".repeat(400);
            let edited = format!("{narrow}\n{wider}");
            editor.update(cx, |state, cx| state.set_value(edited.as_str(), window, cx));
            window.draw(cx).clear(cx);
            assert_horizontal_scroll_reaches_line_end(&editor, edited.len(), window, cx);

            // A larger font must widen the extent instead of reusing the old
            // measurement.
            let before = editor.read(cx).scroll_size.width;
            window.set_rem_size(px(24.));
            window.draw(cx).clear(cx);
            let after = editor.read(cx).scroll_size.width;
            assert!(
                after > before,
                "growing the font should widen the scroll extent: {after} > {before}"
            );
            assert_horizontal_scroll_reaches_line_end(&editor, edited.len(), window, cx);
        });
    }

    #[gpui::test]
    fn aligned_horizontal_scroll_clamps_deferred_targets(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"wide text ".repeat(80), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let mut layout = editor.read(cx).last_layout.clone().unwrap();
            let input_bounds = editor.read(cx).input_bounds;
            let element = TextElement::new(editor.clone());

            for alignment in [TextAlign::Left, TextAlign::Right, TextAlign::Center] {
                layout.text_align = alignment;
                for overflow in [px(0.), px(120.)] {
                    let scroll_size =
                        size(input_bounds.size.width + overflow, input_bounds.size.height);
                    let minimum = if alignment == TextAlign::Left {
                        -overflow
                    } else {
                        -overflow - CURSOR_WIDTH
                    };
                    editor.update(cx, |state, _| {
                        state.text_align = alignment;
                        state.last_selected_range = Some(*state.active_selection());
                        state.deferred_scroll_offset = Some(point(minimum, px(0.)));
                    });
                    let mut bounds = input_bounds;
                    let (expected, _, _, _) =
                        element.layout_cursors(&layout, &mut bounds, scroll_size, false, false, cx);

                    for target in [minimum - px(100.), px(100.)] {
                        editor.update(cx, |state, _| {
                            state.deferred_scroll_offset = Some(point(target, px(0.)));
                        });
                        let mut bounds = input_bounds;
                        let (carets, offset, _, _) = element.layout_cursors(
                            &layout,
                            &mut bounds,
                            scroll_size,
                            false,
                            false,
                            cx,
                        );
                        let expected_offset = if target < minimum { minimum } else { px(0.) };
                        assert_eq!(offset.x, expected_offset);
                        assert_eq!(bounds.left(), input_bounds.left() + expected_offset);
                        if target < minimum {
                            assert_eq!(carets[0].bounds, expected[0].bounds);
                        }
                        if alignment == TextAlign::Right {
                            assert!(carets[0].bounds.right() <= input_bounds.right());
                        }
                        editor.update(cx, |state, cx| {
                            state.scroll_size = scroll_size;
                            state.update_scroll_offset(Some(offset), cx);
                            assert_eq!(state.scroll_handle.offset().x, expected_offset);
                        });
                    }
                }
            }
        });
    }

    #[gpui::test]
    fn deferred_horizontal_scroll_moves_every_caret(cx: &mut TestAppContext) {
        use super::super::{cursor::CursorSelection, selection::CursorId};

        let (editor, window) = decoration_editor(cx, &"wide text ".repeat(80), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let layout = editor.read(cx).last_layout.clone().unwrap();
            let input_bounds = editor.read(cx).input_bounds;
            let scroll_size = size(input_bounds.size.width + px(120.), input_bounds.size.height);
            let element = TextElement::new(editor.clone());

            for offsets in [[0, 2, 4], [0, 4, 2], [4, 0, 2]] {
                editor.update(cx, |state, _| {
                    state.selections.replace_all(
                        offsets
                            .into_iter()
                            .enumerate()
                            .map(|(id, offset)| {
                                CursorSelection::new(CursorId::new(id), offset, offset)
                            })
                            .collect(),
                    );
                    state.last_selected_range = Some(*state.active_selection());
                    state.scroll_handle.set_offset(point(px(0.), px(0.)));
                    state.deferred_scroll_offset = None;
                });
                let mut bounds = input_bounds;
                let (baseline, _, _, _) =
                    element.layout_cursors(&layout, &mut bounds, scroll_size, false, false, cx);
                editor.update(cx, |state, _| {
                    state.deferred_scroll_offset = Some(point(px(-60.), px(0.)));
                });
                let mut bounds = input_bounds;
                let (carets, offset, _, _) =
                    element.layout_cursors(&layout, &mut bounds, scroll_size, false, false, cx);
                assert_eq!(offset.x, px(-60.));
                assert_eq!(carets.len(), 3);
                for (caret, original) in carets.iter().zip(baseline) {
                    assert_eq!(caret.bounds.left(), original.bounds.left() - px(60.));
                }
            }
        });
    }

    #[gpui::test]
    fn gutter_typography_updates_wrapping_scrollbars_and_pointer_coordinates(
        cx: &mut TestAppContext,
    ) {
        let assert_widths_match = |actual: Pixels, expected: Pixels| {
            // Bounds widths subtract absolute f32 coordinates, so moving the
            // gutter can change rounding even when glyph metrics are unchanged.
            // A 0.001px floor covers that cancellation while still rejecting
            // changes large enough to affect the editor's visible geometry.
            let tolerance =
                (actual.abs().max(expected.abs()).max(px(1.)) * (4. * f32::EPSILON)).max(px(0.001));
            assert!(
                (actual - expected).abs() <= tolerance,
                "{actual:?} != {expected:?} (roundoff tolerance: {tolerance:?})",
            );
        };

        let (editor, window) = decoration_editor(cx, &"hello world ".repeat(40), true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let (baseline_width, baseline_wrap, body_height, body_glyph_width) =
            cx.update(|window, cx| {
                editor.update(cx, |state, cx| state.set_selected_range(0..0, cx));
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                (
                    layout.line_number_width,
                    layout.wrap_width.unwrap(),
                    layout.line_height,
                    state.range_to_bounds(&(0..1)).unwrap().size.width,
                )
            });

        let mut previous: Option<(Pixels, Pixels, Pixels, Bounds<Pixels>)> = None;
        for gap in [px(0.), px(12.), px(24.), px(0.)] {
            window
                .update(&mut cx, |view, _, cx| {
                    view.1 = Some(gap);
                    cx.notify();
                })
                .unwrap();
            let (column_width, wrap_width, scrollbar_bounds, click_position) =
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let state = editor.read(cx);
                    let layout = state.last_layout.as_ref().unwrap();
                    assert_eq!(layout.line_height, body_height);
                    assert_widths_match(
                        state.range_to_bounds(&(0..1)).unwrap().size.width,
                        body_glyph_width,
                    );
                    assert!(layout.line_number_width > baseline_width);
                    assert!(layout.wrap_width.unwrap() < baseline_wrap);

                    let column_width = layout.line_number_width - gap - FOLD_ICON_HITBOX_WIDTH;
                    let mut number_style = TextStyle::default();
                    number_style.font_family = ".SystemUIFont".into();
                    // Assert actual painted labels fit, rather than assuming a
                    // punctuation glyph represents this font's digit advances.
                    for number in ["1", "10", "123", "444", "888", "999"] {
                        let number = window.text_system().shape_line(
                            number.into(),
                            px(32.),
                            &[number_style.to_run(number.len())],
                            None,
                        );
                        assert_widths_match(column_width.max(number.width), column_width);
                    }

                    let caret = state.prepaint_caret_geometry().unwrap().cursor_bounds();
                    (
                        column_width,
                        layout.wrap_width.unwrap(),
                        state.editor_scrollbar_snapshot.get().unwrap().layout.bounds,
                        point(caret.left() + px(1.), caret.center().y),
                    )
                });

            if let Some((previous_gap, previous_column, previous_wrap, previous_scrollbar)) =
                previous
            {
                // A new gap changes wrapping, but the number/folding lane and
                // scrollbar origin must not drift along with the blank space.
                assert_widths_match(column_width, previous_column);
                assert_widths_match(wrap_width + gap, previous_wrap + previous_gap);
                assert_widths_match(scrollbar_bounds.origin.x, previous_scrollbar.origin.x);
                assert_widths_match(scrollbar_bounds.size.width, previous_scrollbar.size.width);
                assert_eq!(scrollbar_bounds.origin.y, previous_scrollbar.origin.y);
                assert_eq!(scrollbar_bounds.size.height, previous_scrollbar.size.height);
            }
            previous = Some((gap, column_width, wrap_width, scrollbar_bounds));

            cx.simulate_click(click_position, gpui::Modifiers::default());
            editor.read_with(&cx, |state, _| assert_eq!(state.selected_range(), 0..0));
        }

        window
            .update(&mut cx, |view, _, cx| {
                view.1 = Some(px(12.));
                cx.notify();
            })
            .unwrap();
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_line_number(false, window, cx);
            });
            window.draw(cx).clear(cx);
            assert_eq!(
                editor
                    .read(cx)
                    .last_layout
                    .as_ref()
                    .unwrap()
                    .line_number_width,
                px(12.) + FOLD_ICON_HITBOX_WIDTH,
            );
            editor.update(cx, |state, cx| state.set_folding(false, window, cx));
            window.draw(cx).clear(cx);
            assert_eq!(
                editor
                    .read(cx)
                    .last_layout
                    .as_ref()
                    .unwrap()
                    .line_number_width,
                px(12.)
            );
        });
    }

    #[gpui::test]
    fn row_bounds_cover_soft_wrapped_rows_that_are_laid_out(cx: &mut TestAppContext) {
        let text = format!(
            "{}\nshort\ntop\nhidden\nend\n{}",
            "word ".repeat(8),
            "x\n".repeat(60)
        );
        let (editor, window) = decoration_editor(cx, &text, true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let unpainted = cx.new(|cx| EditorState::new(window, cx).default_value("a"));
            assert!(
                unpainted.read(cx).row_bounds(0).is_none(),
                "nothing laid out"
            );

            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(2, 4)], cx);
                state.display_map.set_folded(2, true);
                cx.notify();
            });
            window.draw(cx).clear(cx);
            {
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                let wrapped = state.row_bounds(0).unwrap();
                assert_eq!(
                    wrapped.origin,
                    point(
                        state.input_bounds.origin.x,
                        state.last_bounds.unwrap().origin.y + layout.visible_top
                    )
                );
                assert_eq!(wrapped.size.width, state.input_bounds.size.width);
                assert!(wrapped.size.height > layout.line_height, "{wrapped:?}");

                let next = state.row_bounds(1).unwrap();
                assert_eq!(next.origin.y, wrapped.bottom());
                assert_eq!(next.size.height, layout.line_height);
                assert!(state.row_bounds(3).is_none(), "folded away");
                assert_eq!(
                    state.row_bounds(4).unwrap().origin.y,
                    state.row_bounds(2).unwrap().bottom()
                );
            }

            editor.update(cx, |state, cx| {
                let height = state.last_layout.as_ref().unwrap().line_height;
                state.set_scroll_offset(point(px(0.), -height * 30.), cx);
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let visible = state.visible_row_range().unwrap();
            assert!(state.row_bounds(0).is_none(), "scrolled out of view");
            assert!(state.row_bounds(visible.start + 1).is_some());
        });
    }

    #[gpui::test]
    fn the_display_row_map_is_what_the_layout_draws(cx: &mut TestAppContext) {
        // A soft-wrapped first line, a folded one, and a last line that wraps
        // as the first does but is never laid out.
        let text = format!(
            "{}\nshort\ntop\nhidden\nend\n{}{}",
            "word ".repeat(8),
            "x\n".repeat(40),
            "word ".repeat(8)
        );
        let last = 45;
        let (editor, window) = decoration_editor(cx, &text, true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let unpainted = cx.new(|cx| EditorState::new(window, cx).default_value("a\nb"));
            assert_eq!(
                unpainted.read(cx).display_map().display_row_count(),
                0,
                "nothing laid out"
            );

            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(2, 4)], cx);
                state.display_map.set_folded(2, true);
                cx.notify();
            });
            window.draw(cx).clear(cx);
            {
                let state = editor.read(cx);
                let line_height = state.line_height().unwrap();
                let map: &crate::input::DisplayMap = state.display_map();
                assert!(map.buffer_line_to_display_row_range(3).is_none());
                for line in [0, 1, 2, 4, last] {
                    let point = crate::input::BufferPoint::new(line, 0);
                    let display = map.buffer_pos_to_display_pos(point);
                    assert_eq!(map.display_pos_to_buffer_pos(display), point);
                }
                let wrapped = state
                    .display_map()
                    .buffer_line_to_display_row_range(0)
                    .unwrap();
                assert_eq!(wrapped.start, 0);
                assert!(wrapped.len() > 1, "{wrapped:?}");
                assert_eq!(
                    state.row_bounds(0).unwrap().size.height,
                    line_height * wrapped.len() as f32
                );
                assert_eq!(
                    state
                        .display_map()
                        .buffer_line_to_display_row_range(1)
                        .unwrap(),
                    wrapped.end..wrapped.end + 1
                );
                let top = state
                    .display_map()
                    .buffer_line_to_display_row_range(2)
                    .unwrap();
                assert_eq!(
                    state
                        .display_map()
                        .buffer_line_to_display_row_range(4)
                        .unwrap()
                        .start,
                    top.end
                );

                let below = state
                    .display_map()
                    .buffer_line_to_display_row_range(last)
                    .unwrap();
                assert_eq!(below.len(), wrapped.len());
                assert_eq!(below.end, map.display_row_count());
                assert!(state.row_bounds(last).is_none(), "not laid out");

                for line in [0, 1, 2, 4, 5, last] {
                    for row in map.buffer_line_to_display_row_range(line).unwrap() {
                        assert_eq!(map.display_row_to_buffer_line(row), line);
                    }
                }
                assert!(map.buffer_line_to_display_row_range(last + 1).is_none());
            }

            // Laid out at last, the line takes the rows the map gave it. A
            // scroll moves no row, so the version stays.
            let version = editor.read(cx).display_map().version();
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(-10_000.)), cx);
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            {
                let state = editor.read(cx);
                assert_eq!(state.display_map().version(), version);
                let line_height = state.line_height().unwrap();
                let below = state
                    .display_map()
                    .buffer_line_to_display_row_range(last)
                    .unwrap();
                let bounds = state.row_bounds(last).unwrap();
                assert_eq!(bounds.size.height, line_height * below.len() as f32);
                assert_eq!(
                    bounds.origin.y - state.last_bounds.unwrap().origin.y - state.scroll_offset().y,
                    line_height * below.start as f32
                );
            }

            // Without soft wrap every line is one row, and the version moved.
            editor.update(cx, |state, cx| state.set_soft_wrap(false, window, cx));
            window.draw(cx).clear(cx);
            {
                let state = editor.read(cx);
                assert_ne!(state.display_map().version(), version);
                assert_eq!(
                    state
                        .display_map()
                        .buffer_line_to_display_row_range(0)
                        .unwrap(),
                    0..1
                );
                assert_eq!(state.display_map().display_row_to_buffer_line(5), 6);
            }

            // So does opening a fold, an edit, and closing a fold.
            let version = editor.read(cx).display_map().version();
            editor.update(cx, |state, cx| {
                state.display_map.set_folded(2, false);
                cx.notify();
            });
            assert_ne!(editor.read(cx).display_map().version(), version);
            let version = editor.read(cx).display_map().version();
            editor.update(cx, |state, cx| state.insert("x", window, cx));
            assert_ne!(editor.read(cx).display_map().version(), version);
            let version = editor.read(cx).display_map().version();
            editor.update(cx, |state, cx| {
                state.display_map.set_folded(2, true);
                cx.notify();
            });
            assert!(editor.read(cx).display_map().is_folded_at(2));
            assert_ne!(editor.read(cx).display_map().version(), version);
        });
    }

    /// Hands out the spacers it holds, and counts how often it was asked.
    #[derive(Default)]
    struct HeldSpacers {
        spacers: std::cell::RefCell<Vec<crate::input::Spacer>>,
        asked: std::cell::Cell<usize>,
    }

    impl crate::input::SpacerProvider for HeldSpacers {
        fn spacers(&self, lines: Range<usize>, _: &App) -> Vec<crate::input::Spacer> {
            self.asked.set(self.asked.get() + 1);
            self.spacers
                .borrow()
                .iter()
                .filter(|spacer| lines.contains(&spacer.line()))
                .cloned()
                .collect()
        }
    }

    /// Five short lines, the second long enough to wrap when `wrap` is on, then
    /// twenty more and an empty one; padded by `spacers`.
    fn spaced_editor(
        cx: &mut TestAppContext,
        wrap: bool,
        spacers: Vec<crate::input::Spacer>,
    ) -> (
        Entity<EditorState>,
        gpui::WindowHandle<DecorationHarness>,
        Rc<HeldSpacers>,
    ) {
        let text = format!(
            "one\n{}\nthree\nfour\nfive\n{}",
            "word ".repeat(8),
            "x\n".repeat(20)
        );
        let (editor, window) = decoration_editor(cx, &text, wrap);
        let held = Rc::new(HeldSpacers::default());
        *held.spacers.borrow_mut() = spacers;
        cx.update(|cx| {
            editor.update(cx, |state, cx| {
                state.set_spacer_provider(Some(held.clone()), cx);
            });
        });
        (editor, window, held)
    }

    /// The display row a laid-out caret or element stands on.
    fn row_at(state: &EditorState, y: Pixels) -> usize {
        let layout = state.last_layout.as_ref().unwrap();
        let top = state.last_bounds.unwrap().origin.y + state.scroll_offset().y;
        ((y - top) / layout.line_height).floor() as usize
    }

    /// The display rows of a visible line's text.
    fn text_rows(state: &EditorState, line: usize) -> Range<usize> {
        state
            .display_map()
            .buffer_line_to_display_row_range(line)
            .unwrap()
    }

    #[gpui::test]
    fn spacer_rows_are_display_rows_that_push_every_row_below_them(cx: &mut TestAppContext) {
        use crate::input::{BufferPoint, DisplayPoint, Spacer};
        for wrap in [false, true] {
            let (editor, window, _) = spaced_editor(
                cx,
                wrap,
                vec![
                    Spacer::above(0, 1),
                    Spacer::below(0, 2),
                    Spacer::below(1, 3),
                    Spacer::below(25, 4),
                ],
            );
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let (line_height, wrapped, starts, scroll_height) = {
                    let state = editor.read(cx);
                    let line_height = state.line_height().unwrap();
                    let wrapped = text_rows(state, 1).len();
                    assert_eq!(wrapped > 1, wrap);
                    assert_eq!(state.display_map().display_row_count(), 25 + wrapped + 10);
                    let starts: Vec<usize> =
                        (0..5).map(|line| text_rows(state, line).start).collect();
                    assert_eq!(starts, [1, 4, 7 + wrapped, 8 + wrapped, 9 + wrapped]);
                    for row in 0..state.display_map().display_row_count() + 2 {
                        let spacer = [0, 2, 3].contains(&row)
                            || (4 + wrapped..7 + wrapped).contains(&row)
                            || (31 + wrapped..35 + wrapped).contains(&row);
                        assert_eq!(
                            state.display_map().is_spacer_row(row),
                            spacer,
                            "row {row}, wrap {wrap}"
                        );
                    }
                    let map = state.display_map();
                    assert_eq!(map.display_row_to_buffer_line(0), 0);
                    assert_eq!(map.display_row_to_buffer_line(3), 0);
                    assert_eq!(map.display_row_to_buffer_line(6 + wrapped), 1);
                    let last_row = map.display_pos_to_buffer_pos(DisplayPoint::new(3 + wrapped, 0));
                    assert_eq!(
                        map.display_pos_to_buffer_pos(DisplayPoint::new(6 + wrapped, 0)),
                        last_row
                    );
                    assert_eq!(
                        map.display_pos_to_buffer_pos(DisplayPoint::new(0, 0)),
                        BufferPoint::new(0, 0)
                    );

                    // Every laid-out row is drawn at its display row, its height its own.
                    let top = state.last_bounds.unwrap().origin.y;
                    let laid_out = &state.last_layout.as_ref().unwrap().visible_buffer_lines;
                    assert!(laid_out.contains(&1));
                    for &line in laid_out {
                        let start = text_rows(state, line).start;
                        let bounds = state.row_bounds(line).unwrap();
                        assert_eq!(bounds.origin.y - top, line_height * start);
                        assert_eq!(
                            bounds.size.height,
                            line_height * text_rows(state, line).len()
                        );
                    }
                    (line_height, wrapped, starts, state.scroll_size.height)
                };

                // The caret on the last line is scrolled into view past every spacer.
                editor.update(cx, |state, cx| {
                    state.set_cursor_position(Position::new(25, 0), window, cx);
                });
                window.draw(cx).clear(cx);
                window.draw(cx).clear(cx);
                {
                    // The caret is laid out where it is painted.
                    let state = editor.read(cx);
                    let caret = state.last_layout.as_ref().unwrap().cursor_bounds.unwrap();
                    let shown = caret.center();
                    assert!(state.input_bounds.contains(&shown), "{caret:?}");
                    assert_eq!(row_at(state, shown.y), 30 + wrapped);
                }

                // Without the provider the rows close up, and the scroll height
                // is ten rows shorter.
                editor.update(cx, |state, cx| state.set_spacer_provider(None, cx));
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                assert_eq!(state.display_map().display_row_count(), 25 + wrapped);
                assert_eq!(text_rows(state, 1).start, starts[1] - 3);
                assert_eq!(scroll_height - state.scroll_size.height, line_height * 10);
            });
        }
    }

    #[gpui::test]
    fn a_spacer_background_stays_on_its_rows_when_scrolled(cx: &mut TestAppContext) {
        use crate::input::Spacer;
        let color = gpui::hsla(0., 1., 0.5, 1.);
        let (editor, window, _) =
            spaced_editor(cx, false, vec![Spacer::below(1, 2).with_background(color)]);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            for scroll in [px(0.), px(-30.)] {
                editor.update(cx, |state, cx| {
                    state.set_scroll_offset(point(px(0.), scroll), cx)
                });
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                assert_eq!(state.scroll_offset().y, scroll);
                let layout = state.last_layout.as_ref().unwrap();
                let rows = state
                    .display_map
                    .spacer_backgrounds(0..state.display_map.buffer_line_count())
                    .collect();
                let placed = place_spacer_backgrounds(layout, rows, None);
                let top = state.row_bounds(1).unwrap().bottom() - state.last_bounds.unwrap().top();
                assert_eq!(placed, [(top, layout.line_height * 2, color)], "{scroll:?}");
            }
        });
    }

    #[gpui::test]
    fn the_caret_and_a_click_never_stand_on_a_spacer_row(cx: &mut TestAppContext) {
        use crate::input::{MoveDown, MoveUp, Spacer};
        for wrap in [false, true] {
            let (editor, window, _) = spaced_editor(
                cx,
                wrap,
                vec![
                    Spacer::below(0, 2),
                    Spacer::above(1, 1),
                    Spacer::below(25, 3),
                ],
            );
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            let (above_one, below_zero) = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let wrapped = text_rows(editor.read(cx), 1).len();
                let line = |editor: &Entity<EditorState>, cx: &App| {
                    editor.read(cx).cursor_position().line as usize
                };

                editor.update(cx, |state, cx| {
                    state.set_cursor_position(Position::new(0, 1), window, cx);
                    state.down(&MoveDown, window, cx);
                });
                assert_eq!(line(&editor, cx), 1, "past the rows between lines 0 and 1");
                window.draw(cx).clear(cx);
                {
                    let state = editor.read(cx);
                    let caret = state.last_layout.as_ref().unwrap().cursor_bounds.unwrap();
                    assert_eq!(row_at(state, caret.center().y), 4);
                }
                for _ in 0..wrapped {
                    editor.update(cx, |state, cx| state.down(&MoveDown, window, cx));
                }
                assert_eq!(line(&editor, cx), 2);
                editor.update(cx, |state, cx| state.up(&MoveUp, window, cx));
                assert_eq!(line(&editor, cx), 1);
                for _ in 0..wrapped {
                    editor.update(cx, |state, cx| state.up(&MoveUp, window, cx));
                }
                assert_eq!(line(&editor, cx), 0);

                // Down from the last line, with spacers below it, stays on it.
                editor.update(cx, |state, cx| {
                    state.set_cursor_position(Position::new(25, 0), window, cx);
                    state.down(&MoveDown, window, cx);
                });
                assert_eq!(line(&editor, cx), 25);

                // A block selection takes the rows of text and none of the spacers.
                if !wrap {
                    editor.update(cx, |state, cx| {
                        state.build_columnar_selection(
                            crate::input::state::ColumnarPoint::new(1, 0),
                            crate::input::state::ColumnarPoint::new(6, 0),
                            cx,
                        );
                        let ranges: Vec<_> =
                            state.selections.iter().map(|s| (s.start, s.end)).collect();
                        assert_eq!(ranges, vec![(1, 2), (5, 6)]);
                    });
                }

                editor.update(cx, |state, cx| {
                    state.set_cursor_position(Position::new(0, 0), window, cx);
                });
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                let origin = state.last_bounds.unwrap().origin;
                // The x of the third character of a line, on the row `row`.
                let at = |line: usize, row: f32| {
                    let x = layout.text_origin_x
                        + layout
                            .line(line)
                            .unwrap()
                            .position_for_index(2, layout, false)
                            .unwrap()
                            .x;
                    origin + point(x, layout.line_height * row)
                };
                (at(1, 3.5), at(0, 1.5))
            });

            // A click on a spacer row is a click on the row of text beside it.
            cx.simulate_click(below_zero, gpui::Modifiers::default());
            editor.read_with(&cx, |state, _| {
                assert_eq!(state.selected_range(), 2..2, "wrap {wrap}");
            });
            cx.simulate_click(above_one, gpui::Modifiers::default());
            editor.read_with(&cx, |state, _| {
                assert_eq!(state.selected_range(), 6..6, "wrap {wrap}");
            });
        }
    }

    #[gpui::test]
    fn bands_and_fold_icons_stand_on_text_rows_only(cx: &mut TestAppContext) {
        use crate::input::Spacer;
        for wrap in [false, true] {
            let (editor, window, _) = spaced_editor(
                cx,
                wrap,
                vec![
                    Spacer::below(0, 2).with_background(gpui::blue()),
                    Spacer::above(2, 1),
                    Spacer::below(2, 1),
                ],
            );
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, cx| {
                let icons = record_fold_icons(&editor, cx);
                editor.update(cx, |state, cx| {
                    state.apply_highlighter_fold_candidates(vec![FoldRange::new(2, 4)], cx);
                    state.create_line_decorations_collection(Bands::new(false), cx);
                });
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                let line_height = layout.line_height;
                let start = |line| text_rows(state, line).start;

                // A band for every laid-out line, on its text rows.
                for (ix, (band_top, height)) in layout.row_extents().enumerate() {
                    let line = layout.visible_buffer_lines[ix];
                    assert_eq!(band_top, line_height * start(line));
                    assert_eq!(height, line_height * text_rows(state, line).len());
                }

                // The fold icon of line 2 is on its row, not on the spacer above it.
                let icon = *icons.borrow().first().expect("a fold icon is laid out");
                assert_eq!(row_at(state, icon.center().y), start(2));

                // A spacer's background covers its rows and nothing else.
                let backgrounds: Vec<_> = state.display_map.spacer_backgrounds(0..26).collect();
                assert_eq!(backgrounds, vec![(1..3, gpui::blue())]);
                assert_eq!(start(1), 3);
            });
        }
    }

    #[gpui::test]
    fn ranges_are_laid_out_on_text_rows_only(cx: &mut TestAppContext) {
        use crate::input::Spacer;
        for wrap in [false, true] {
            let (editor, window, _) = spaced_editor(
                cx,
                wrap,
                vec![
                    Spacer::above(0, 1),
                    Spacer::below(1, 2),
                    Spacer::above(2, 1),
                ],
            );
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                // From the middle of line 0 to the middle of line 2: a selection, a
                // search match and a colour box are all laid out this way.
                let end = state.text.line_start_offset(2) + 3;
                let corners =
                    TextElement::<EditorMode>::layout_range_corners(&(1..end), layout).unwrap();
                let rows: Vec<usize> = corners
                    .iter()
                    .map(|corners| (corners.top_left.y / layout.line_height).round() as usize)
                    .collect();
                let expected: Vec<usize> = [0, 1, 2]
                    .into_iter()
                    .flat_map(|line| text_rows(state, line))
                    .collect();
                assert_eq!(rows, expected, "wrap {wrap}");
                assert!(
                    rows.iter()
                        .all(|&row| !state.display_map().is_spacer_row(row))
                );
                assert_eq!(rows[0], 1);
            });
        }
    }

    #[gpui::test]
    fn spacers_beside_a_right_gutter_and_a_left_scroll_bar(cx: &mut TestAppContext) {
        use crate::input::Spacer;
        let (editor, window, _) = spaced_editor(cx, true, vec![Spacer::below(0, 3)]);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let in_text = cx.update(|window, cx| {
            let icons = record_fold_icons(&editor, cx);
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(1, 3)], cx);
                state.set_gutter_side(Side::Right, cx);
                state.set_scrollbar_placement(ScrollbarPlacement::BottomLeft, cx);
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let icon = *icons.borrow().first().expect("a fold icon is laid out");
            assert!(icon.left() > state.input_bounds.left() + layout.text_width);
            assert_eq!(row_at(state, icon.center().y), 4);
            let x = layout.text_origin_x
                + layout.lines[1]
                    .position_for_index(2, layout, false)
                    .unwrap()
                    .x;
            state.last_bounds.unwrap().origin + point(x, layout.line_height * 4.5)
        });
        cx.simulate_click(in_text, gpui::Modifiers::default());
        editor.read_with(&cx, |state, _| {
            assert_eq!(state.selected_range(), 6..6);
        });
    }

    #[gpui::test]
    fn spacers_are_asked_for_when_the_rows_move(cx: &mut TestAppContext) {
        use crate::input::Spacer;
        let (editor, window, held) = spaced_editor(
            cx,
            true,
            vec![
                Spacer::below(1, 2),
                Spacer::below(3, 5),
                Spacer::below(40, 9),
            ],
        );
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(held.asked.get(), 1);
            // Line 40 does not exist.
            assert_eq!(editor.read(cx).display_map.spacer_row_count(), 7);

            // A frame, or a scroll, moves no row.
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(-40.)), cx);
            });
            window.draw(cx).clear(cx);
            assert_eq!(held.asked.get(), 1);

            // An edit, a rewrap, a fold and a refresh do. The spacers are placed
            // again at once, before the provider is asked: a line that now wraps
            // to more rows has no spacer inside it.
            editor.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(1, 0), window, cx);
                state.insert("more ".repeat(8), window, cx);
            });
            {
                let state = editor.read(cx);
                assert_eq!(
                    text_rows(state, 1).len(),
                    state.display_map.visible_wrap_row_count_for_buffer_line(1)
                );
                assert!(text_rows(state, 1).len() > 2);
            }
            window.draw(cx).clear(cx);
            assert_eq!(held.asked.get(), 2);
            editor.update(cx, |state, cx| state.set_soft_wrap(false, window, cx));
            window.draw(cx).clear(cx);
            assert_eq!(held.asked.get(), 3);
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(2, 4)], cx);
                state.display_map.set_folded(2, true);
                cx.notify();
            });
            window.draw(cx).clear(cx);
            assert_eq!(held.asked.get(), 4);
            // Line 3 is folded away, and its spacers with it.
            assert_eq!(editor.read(cx).display_map.spacer_row_count(), 2);
            // The same answer leaves the version; cached rows stay valid.
            let version = editor.read(cx).display_map().version();
            editor.update(cx, |state, cx| state.refresh_spacers(cx));
            window.draw(cx).clear(cx);
            assert_eq!(held.asked.get(), 5);
            assert_eq!(editor.read(cx).display_map().version(), version);

            // A different one moves it, without asking the provider anew.
            *held.spacers.borrow_mut() = vec![Spacer::below(1, 4)];
            editor.update(cx, |state, cx| state.refresh_spacers(cx));
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            assert_eq!(held.asked.get(), 6);
            assert_ne!(editor.read(cx).display_map().version(), version);
            assert_eq!(editor.read(cx).display_map.spacer_row_count(), 4);
        });
    }

    #[gpui::test]
    fn the_display_map_version_moves_with_the_wrap_width(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"word ".repeat(16), true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        let read = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let map = editor.read(cx).display_map();
                (map.version(), map.display_row_count())
            })
        };
        draw(&mut cx);
        let (version, rows) = read(&mut cx);
        assert!(rows > 1, "{rows}");

        draw(&mut cx);
        assert_eq!(read(&mut cx), (version, rows));

        cx.simulate_resize(size(px(480.), px(140.)));
        draw(&mut cx);
        let (wider, fewer) = read(&mut cx);
        assert!(fewer < rows, "{fewer} < {rows}");
        assert_ne!(wider, version);
    }

    /// Prose long enough that a frame with no wrap budget leaves lines to wrap.
    fn long_wrapped_editor(cx: &mut TestAppContext) -> (Entity<EditorState>, VisualTestContext) {
        TEST_WRAP_BUDGET.with(|budget| budget.set(Some(Duration::ZERO)));
        let text = (0..300)
            .map(|line| format!("{line} {}", "some words to wrap ".repeat(1 + line % 5)))
            .collect::<Vec<_>>()
            .join("\n");
        let (editor, window) = decoration_editor(cx, &text, true);
        let cx = VisualTestContext::from_window(window.into(), cx);
        (editor, cx)
    }

    fn draw_frame(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// Draw frames until no line waits to be wrapped; returns how many it took.
    fn draw_until_wrapped(editor: &Entity<EditorState>, cx: &mut VisualTestContext) -> usize {
        let mut frames = 0;
        while cx.update(|_, cx| editor.read(cx).display_map.has_stale_lines()) {
            frames += 1;
            assert!(frames < 2000, "the wrap must finish");
            draw_frame(cx);
        }
        frames
    }

    /// The rows of each buffer line, wrapped in full at the editor's current width.
    fn fully_wrapped_rows(editor: &Entity<EditorState>, cx: &mut App) -> Vec<usize> {
        let state = editor.read(cx);
        let (font, font_size) = state.display_map.font();
        let mut map = DisplayMap::new(font.clone(), font_size, state.display_map.wrap_width());
        let tab_size = state.mode.tab_size().tab_size;
        let wrapping_indent = state.wrapping_indent;
        let text = state.text.clone();
        map.set_tab_size(tab_size, cx);
        map.set_wrapping_indent(wrapping_indent, cx);
        map.ensure_text_prepared(&text, cx);
        (0..map.buffer_line_count())
            .map(|line| map.visible_wrap_row_count_for_buffer_line(line))
            .collect()
    }

    fn rows_per_line(editor: &Entity<EditorState>, cx: &App) -> Vec<usize> {
        let map = &editor.read(cx).display_map;
        (0..map.buffer_line_count())
            .map(|line| map.visible_wrap_row_count_for_buffer_line(line))
            .collect()
    }

    /// A reveal asked for while lines above the target still wait to be wrapped lands on the
    /// target once wrapping settles, not short of it (#5052).
    #[gpui::test]
    fn revealing_a_far_offset_while_lines_wait_to_wrap_lands_on_it(cx: &mut TestAppContext) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        draw_until_wrapped(&editor, &mut cx);
        // Wider: every line wraps to fewer rows, so stale lines above the target hold too many.
        cx.simulate_resize(size(px(480.), px(140.)));
        draw_frame(&mut cx);
        assert!(
            cx.update(|_, cx| editor.read(cx).display_map.has_stale_lines_in(0..290)),
            "lines above the target still wait to be wrapped"
        );
        let target = cx.update(|_, cx| {
            let state = editor.read(cx);
            state.text.line_start_offset(290)
        });
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_selected_range(target..target, cx);
            })
        });
        draw_until_wrapped(&editor, &mut cx);
        draw_frame(&mut cx);
        cx.update(|_, cx| {
            let state = editor.read(cx);
            let visible = state.last_layout.as_ref().unwrap().visible_range.clone();
            assert!(visible.contains(&290), "line 290 in {visible:?}");
        });
    }

    /// After a width change, the lines on screen are wrapped for the new width in the frame
    /// that draws them; the others follow over the next frames and end as a full wrap.
    #[gpui::test]
    fn a_width_change_wraps_the_visible_lines_first_and_the_rest_over_frames(
        cx: &mut TestAppContext,
    ) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        assert!(
            cx.update(|_, cx| editor.read(cx).display_map.has_stale_lines()),
            "the first layout leaves lines to wrap"
        );
        assert!(draw_until_wrapped(&editor, &mut cx) > 1);
        cx.update(|_, cx| assert_eq!(rows_per_line(&editor, cx), fully_wrapped_rows(&editor, cx)));

        cx.simulate_resize(size(px(330.), px(140.)));
        draw_frame(&mut cx);
        cx.update(|_, cx| {
            let state = editor.read(cx);
            assert!(
                state.display_map.has_stale_lines(),
                "lines off screen still wait"
            );
            let visible = state.last_layout.as_ref().unwrap().visible_range.clone();
            let full = fully_wrapped_rows(&editor, cx);
            let rows = rows_per_line(&editor, cx);
            assert_eq!(rows[visible.clone()], full[visible]);
        });

        draw_until_wrapped(&editor, &mut cx);
        cx.update(|_, cx| {
            let full = fully_wrapped_rows(&editor, cx);
            assert_eq!(rows_per_line(&editor, cx), full);
            assert_eq!(
                editor.read(cx).display_map.display_row_count(),
                full.iter().sum::<usize>()
            );
        });
    }

    /// While the lines above the viewport are wrapped again, the text at its top stays there.
    #[gpui::test]
    fn the_text_at_the_top_stays_while_the_lines_above_are_wrapped(cx: &mut TestAppContext) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        draw_until_wrapped(&editor, &mut cx);

        let line_height = cx.update(|_, cx| {
            let state = editor.read(cx);
            state.last_layout.as_ref().unwrap().line_height
        });
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), -line_height * 150.5), cx);
            });
        });
        draw_frame(&mut cx);
        let before = cx.update(|_, cx| editor.read(cx).scroll_anchor(line_height).unwrap());
        // Where the text that was at the top is drawn: its row, and how far the viewport
        // starts past that row's top.
        let top = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let state = editor.read(cx);
                let line_height = f64::from(f32::from(line_height));
                let row = state
                    .display_map
                    .offset_to_display_row(before.offset, false);
                -state.effective_scroll_y_f64() - row as f64 * line_height
            })
        };
        assert!((top(&mut cx) - before.past_row_top).abs() < 0.01);

        cx.simulate_resize(size(px(330.), px(140.)));
        let mut frames = 0;
        loop {
            draw_frame(&mut cx);
            assert!(
                (top(&mut cx) - before.past_row_top).abs() < 0.01,
                "frame {frames}: the text moved by {}",
                top(&mut cx) - before.past_row_top
            );
            frames += 1;
            if !cx.update(|_, cx| editor.read(cx).display_map.has_stale_lines()) {
                break;
            }
            assert!(frames < 2000);
        }
        let moved = cx.update(|_, cx| {
            let map = &editor.read(cx).display_map;
            map.offset_to_display_row(before.offset, false)
        });
        assert!(
            moved < 150,
            "the lines above take fewer rows at the wider width: {moved}"
        );
    }

    /// After a font size change, the lines on screen are wrapped in the new font in the frame
    /// that draws them; the others follow over the next frames and end as a full wrap.
    #[gpui::test]
    fn a_font_size_change_wraps_the_visible_lines_first_and_the_rest_over_frames(
        cx: &mut TestAppContext,
    ) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        draw_until_wrapped(&editor, &mut cx);

        // The second size comes while lines still wait for the first, as when zooming on.
        for size in [24., 20.] {
            cx.update(|window, _| window.set_rem_size(px(size)));
            draw_frame(&mut cx);
            cx.update(|_, cx| {
                let state = editor.read(cx);
                assert_eq!(state.display_map.font().1, px(size));
                assert!(
                    state.display_map.has_stale_lines(),
                    "lines off screen still wait"
                );
                let visible = state.last_layout.as_ref().unwrap().visible_range.clone();
                let full = fully_wrapped_rows(&editor, cx);
                assert_eq!(rows_per_line(&editor, cx)[visible.clone()], full[visible]);
            });
        }

        assert!(draw_until_wrapped(&editor, &mut cx) > 1);
        cx.update(|_, cx| assert_eq!(rows_per_line(&editor, cx), fully_wrapped_rows(&editor, cx)));
    }

    /// A font size change moves every row and leaves lines above the viewport to wrap: the
    /// text at the top of the viewport stays there, as far into its row as before.
    #[gpui::test]
    fn the_text_at_the_top_stays_when_the_font_size_changes(cx: &mut TestAppContext) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        draw_until_wrapped(&editor, &mut cx);
        let line_height = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| editor.read(cx).last_layout.as_ref().unwrap().line_height)
        };
        let old_height = line_height(&mut cx);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), -old_height * 150.75), cx);
            });
        });
        draw_frame(&mut cx);

        for rem_size in [24., 11.] {
            let height = line_height(&mut cx);
            let before = cx.update(|_, cx| editor.read(cx).scroll_anchor(height).unwrap());
            let part_of_row = before.past_row_top / f64::from(f32::from(height));

            cx.update(|window, _| window.set_rem_size(px(rem_size)));
            let mut frames = 0;
            loop {
                draw_frame(&mut cx);
                let new_height = line_height(&mut cx);
                assert_ne!(new_height, height);
                let rows_past = cx.update(|_, cx| {
                    let state = editor.read(cx);
                    let row = state
                        .display_map
                        .offset_to_display_row(before.offset, false);
                    -state.effective_scroll_y_f64() / f64::from(f32::from(new_height)) - row as f64
                });
                assert!(
                    (rows_past - part_of_row).abs() < 0.01,
                    "{rem_size} px, frame {frames}: {rows_past} rows past the text, not {part_of_row}"
                );
                frames += 1;
                if !cx.update(|_, cx| editor.read(cx).display_map.has_stale_lines()) {
                    break;
                }
                assert!(frames < 2000);
            }
            assert!(frames > 1);
        }
    }

    /// The lines hidden by a fold on screen are left to the frames that follow, like the other
    /// lines off screen.
    #[gpui::test]
    fn a_font_size_change_leaves_folded_lines_to_later_frames(cx: &mut TestAppContext) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        draw_until_wrapped(&editor, &mut cx);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                let folds = vec![FoldRange::new(0, 200), FoldRange::new(280, 299)];
                state.apply_highlighter_fold_candidates(folds, cx);
                assert!(state.set_folded(0, true, cx));
                assert!(state.set_folded(280, true, cx));
                let map = &state.display_map;
                let count = map.buffer_line_count();
                for line in 0..count {
                    let next = (line + 1..count).find(|&line| !map.is_buffer_line_hidden(line));
                    assert_eq!(map.next_visible_line(line), next.unwrap_or(count), "{line}");
                }
            })
        });
        draw_frame(&mut cx);

        cx.update(|window, _| window.set_rem_size(px(24.)));
        WALKED_LINES.with(|walked| walked.set(0));
        draw_frame(&mut cx);
        // Going over the hidden lines would take the budget of the others in a long fold.
        let walked = WALKED_LINES.with(|walked| walked.get());
        assert!((2..100).contains(&walked), "{walked} lines");
        cx.update(|_, cx| {
            let state = editor.read(cx);
            let visible = &state.last_layout.as_ref().unwrap().visible_buffer_lines;
            assert!(visible.iter().any(|&line| line > 199), "{visible:?}");
            let waits = |line| state.display_map.has_stale_lines_in(line..line + 1);
            assert!(!visible.iter().any(|&line| waits(line)));
            assert!((1..199).filter(|&line| waits(line)).count() > 190);
        });
        draw_until_wrapped(&editor, &mut cx);
    }

    /// A font size of 0, as at the start of a zoom, leaves a scroll offset to go on from.
    #[gpui::test]
    fn a_font_size_of_zero_keeps_the_scroll_offset_finite(cx: &mut TestAppContext) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        draw_until_wrapped(&editor, &mut cx);
        for font_size in [0., 16.] {
            cx.update(|window, _| window.set_rem_size(px(font_size)));
            draw_frame(&mut cx);
            let y = cx.update(|_, cx| editor.read(cx).effective_scroll_y_f64());
            assert!(y.is_finite(), "{y} at a font size of {font_size}");
        }
    }

    /// A caret on screen when the font grows is still on screen in that frame and once the wrap
    /// ends, though the lines above it take more rows than they had.
    #[gpui::test]
    fn a_caret_on_screen_stays_there_when_the_font_grows(cx: &mut TestAppContext) {
        let (editor, mut cx) = long_wrapped_editor(cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        cx.simulate_resize(size(px(240.), px(600.)));
        draw_frame(&mut cx);
        draw_until_wrapped(&editor, &mut cx);
        // On the last row that is whole in the viewport.
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                let line_height = state.last_layout.as_ref().unwrap().line_height;
                let row = (state.input_bounds.size.height / line_height).floor() as usize - 1;
                let map = &state.display_map;
                let caret = map.display_pos_to_buffer_pos(crate::input::DisplayPoint::new(row, 0));
                let caret = state.text.line_start_offset(caret.line) + caret.col;
                state.set_selected_range(caret..caret, cx);
            })
        });
        draw_frame(&mut cx);

        cx.update(|window, _| window.set_rem_size(px(32.)));
        let mut waiting = true;
        while waiting {
            draw_frame(&mut cx);
            waiting = cx.update(|_, cx| {
                let state = editor.read(cx);
                let line_height = state.last_layout.as_ref().unwrap().line_height;
                let row = state
                    .display_map
                    .offset_to_display_row(state.active_selection().cursor_offset(), false);
                let top =
                    row as f64 * f64::from(f32::from(line_height)) + state.effective_scroll_y_f64();
                let viewport = f64::from(f32::from(state.input_bounds.size.height));
                assert!(
                    top >= -0.01 && top + f64::from(f32::from(line_height)) <= viewport + 0.01,
                    "the caret's row starts at {top} in a viewport of {viewport}"
                );
                state.display_map.has_stale_lines()
            });
        }
    }

    /// Moving the caret through lines not wrapped yet goes through their estimated rows to
    /// the end of the text, and each frame shows the caret on lines wrapped for it.
    #[gpui::test]
    fn the_caret_moves_through_lines_not_wrapped_yet(cx: &mut TestAppContext) {
        use crate::input::{MoveDown, MovePageDown};

        let (editor, mut cx) = long_wrapped_editor(cx);
        draw_frame(&mut cx);
        let last_line = cx.update(|_, cx| editor.read(cx).display_map.buffer_line_count() - 1);
        let mut previous = 0;
        let mut crossed_waiting_lines = false;
        for step in 0.. {
            assert!(step < 500, "the caret must reach the end");
            let line = cx.update(|window, cx| {
                editor.update(cx, |state, cx| {
                    crossed_waiting_lines |= state.display_map.has_stale_lines();
                    if step % 2 == 0 {
                        state.page_down(&MovePageDown, window, cx);
                    } else {
                        state.down(&MoveDown, window, cx);
                    }
                    state.cursor_position().line as usize
                })
            });
            assert!(
                line >= previous,
                "step {step}: back from {previous} to {line}"
            );
            previous = line;

            draw_frame(&mut cx);
            cx.update(|_, cx| {
                let state = editor.read(cx);
                let visible = state.last_layout.as_ref().unwrap().visible_range.clone();
                assert!(
                    visible.contains(&line),
                    "step {step}: line {line} off screen"
                );
                let full = fully_wrapped_rows(&editor, cx);
                assert_eq!(rows_per_line(&editor, cx)[visible.clone()], full[visible]);
            });
            if line == last_line {
                break;
            }
        }
        assert!(crossed_waiting_lines);
    }

    #[gpui::test]
    fn custom_gutter_gaps_keep_reordered_columns_and_hit_testing_aligned(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "a\n  b\nc", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 1)], cx);
                state.create_line_decorations_collection(Bands::new(true), cx);
            });
        });
        for gap in [px(0.), px(12.), px(24.)] {
            window
                .update(&mut cx, |view, _, cx| {
                    view.1 = Some(gap);
                    cx.notify();
                })
                .unwrap();
            cx.update(|window, cx| {
                for side in [Side::Left, Side::Right] {
                    for order in GUTTER_ORDERS {
                        editor.update(cx, |state, cx| {
                            state.set_gutter_side(side, cx);
                            state.set_gutter_order(order, cx);
                        });
                        window.draw(cx).clear(cx);
                        let state = editor.read(cx);
                        let layout = state.last_layout.as_ref().unwrap();
                        assert_eq!(layout.gutter_gap, gap);
                        assert!(layout.gutter_icon_width > px(0.));
                        let y = state.row_bounds(1).unwrap().center().y;
                        let mut inset = gap;
                        for column in order {
                            let (x, width) = gutter_column(layout, true, column);
                            if width == px(0.) {
                                continue;
                            }
                            let from_text = if side.is_left() {
                                layout.text_origin_x - (x + width)
                            } else {
                                x - layout.text_origin_x - layout.text_width
                            };
                            assert!(
                                (from_text - inset).abs() < px(0.001),
                                "{gap:?} {side:?} {column:?}"
                            );
                            let hit = state
                                .hit_test(point(state.input_bounds.left() + x + width.half(), y))
                                .unwrap();
                            assert_eq!(hit_column(hit), Some(column));
                            assert_eq!(hit.row, Some(1));
                            inset += width;
                        }
                    }
                }
            });
        }
    }

    #[gpui::test]
    fn editor_line_number_gutter_resizes_with_document_lines(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, &"x\n".repeat(8), false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let narrow = editor
                .read(cx)
                .last_layout
                .as_ref()
                .unwrap()
                .line_number_width;

            let longer_text = "x\n".repeat(99);
            editor.update(cx, |state, cx| {
                state.set_value(longer_text.as_str(), window, cx)
            });
            window.draw(cx).clear(cx);
            let middle = editor
                .read(cx)
                .last_layout
                .as_ref()
                .unwrap()
                .line_number_width;
            assert_eq!(middle, narrow, "one to three digits must share a width");

            let longest_text = "x\n".repeat(999);
            editor.update(cx, |state, cx| {
                state.set_value(longest_text.as_str(), window, cx)
            });
            window.draw(cx).clear(cx);
            let wide = editor
                .read(cx)
                .last_layout
                .as_ref()
                .unwrap()
                .line_number_width;

            assert!(
                wide > narrow,
                "more line-number digits must widen the gutter"
            );
        });
    }

    #[gpui::test]
    fn geometric_decorations_clip_scrolled_viewport_and_cull_offscreen_ranges(
        cx: &mut TestAppContext,
    ) {
        let text = "abcdefghij\n".repeat(100);
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.create_range_decorations_collection(
                    vec![
                        RangeDecoration::new(0..text.len()).with_style(RangeDecorationStyle::Fill),
                        RangeDecoration::new(0..text.len()),
                        RangeDecoration::new(0..3),
                        RangeDecoration::new(text.len() - 3..text.len()),
                    ],
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                let height = state.last_layout.as_ref().unwrap().line_height;
                state.set_scroll_offset(point(px(0.), -height * 40.), cx);
            });
            // Deferred scroll is committed by prepaint and reflected next frame.
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            assert!(layout.visible_range_offset.start > 0);
            assert!(layout.visible_range_offset.end < text.len());
            let all =
                TextElement::<EditorMode>::layout_range_corners(&(0..text.len()), layout).unwrap();
            let clipped = TextElement::<EditorMode>::layout_range_corners(
                &layout.visible_range_offset,
                layout,
            )
            .unwrap();
            assert_eq!(all, clipped);
            assert!(!all.is_empty());
            assert!(TextElement::<EditorMode>::layout_range_corners(&(0..3), layout).is_none());
            // Also execute the production path building seam, not just the corner helper.
            let (fills, frames) = TextElement::new(editor.clone()).layout_range_decorations(
                layout,
                &state.input_bounds,
                window,
                state.input_bounds,
                cx,
            );
            assert_eq!(fills.len(), 1);
            assert_eq!(frames.len(), 1);
        });
    }

    /// Answers with every `name` in the text.
    struct Names;

    impl crate::input::DocumentHighlightProvider for Names {
        fn document_highlights(
            &self,
            text: &Rope,
            _: usize,
            _: &mut Window,
            _: &mut App,
        ) -> gpui::Task<anyhow::Result<Vec<lsp_types::DocumentHighlight>>> {
            let position = |ix: usize| text.offset_to_position(ix);
            let highlights = text
                .to_string()
                .match_indices("name")
                .map(|(ix, name)| lsp_types::DocumentHighlight {
                    range: lsp_types::Range::new(position(ix), position(ix + name.len())),
                    kind: None,
                })
                .collect();
            gpui::Task::ready(Ok(highlights))
        }
    }

    /// An editor with focus and the answer of [`Names`].
    fn document_highlight_editor(
        cx: &mut TestAppContext,
        text: String,
        wrap: bool,
    ) -> (Entity<EditorState>, VisualTestContext) {
        let (editor, window) = decoration_editor(cx, "", wrap);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.activate_window();
            editor.update(cx, |state, cx| {
                let mut long_lines = state.long_lines.borrow_mut();
                long_lines.forced_advance = Some(px(8.));
                long_lines.trust_shaped_windows = true;
                drop(long_lines);
                state.set_value(text, window, cx);
                state.lsp_mut().document_highlight_provider = Some(Rc::new(Names));
                state.focus(window, cx);
            });
        });
        // The first frame after the window is active asks.
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        (editor, cx)
    }

    /// How many rows the layout of the highlights goes over. Of the names on
    /// shaped rows, those in view have to be painted, and no other.
    fn rows_walked_for_document_highlights(
        editor: &Entity<EditorState>,
        cx: &mut VisualTestContext,
    ) -> usize {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let view = state.input_bounds;
            let mut bounds = view;
            bounds.origin.x += state.scroll_offset().x;

            let origin = bounds.origin + point(layout.text_origin_x, px(0.));
            let text = state.text.to_string();
            let names = text.match_indices("name").filter_map(|(ix, name)| {
                let range = ix..ix + name.len();
                let rows = TextElement::<EditorMode>::layout_range_corners(&range, layout)?;
                Some(Bounds::from_corners(
                    origin + rows[0].top_left,
                    origin + rows[0].bottom_right,
                ))
            });
            // A row that is not shaped has no width.
            let is_in_columns = |name: &Bounds<Pixels>| {
                name.size.width > px(0.) && name.left() < view.right() && name.right() > view.left()
            };
            let shaped = names.filter(is_in_columns).collect::<Vec<_>>();
            // A name scrolled below the line numbers is not painted.
            let mut text_area = view;
            text_area.origin.x += layout.line_number_width;
            text_area.size.width -= layout.line_number_width;
            let in_view = shaped.iter().filter(|name| name.intersects(&text_area));
            assert_eq!(window.rendered_scene().paths.len(), in_view.count());
            assert!(!shaped.is_empty());

            WALKED_ROWS.set(0);
            let (fills, frames) = TextElement::new(editor.clone())
                .layout_range_decorations(layout, &bounds, window, view, cx);
            assert!(frames.is_empty());
            // Those in the margin of each side are placed, and then not painted.
            let (placed, shaped) = (fills.len(), shaped.len());
            assert!(
                (shaped..=shaped + 2).contains(&placed),
                "{placed} of {shaped}"
            );
            WALKED_ROWS.get()
        })
    }

    #[gpui::test]
    fn document_highlights_outside_the_visible_lines_get_no_layout(cx: &mut TestAppContext) {
        let (editor, mut cx) = document_highlight_editor(cx, "name\n".repeat(10_000), false);
        for fold in [false, true] {
            if fold {
                // Its lines are between two visible ones, but not visible.
                editor.update(&mut cx, |state, cx| {
                    state.apply_highlighter_fold_candidates(vec![FoldRange::new(1, 9_000)], cx);
                    assert!(state.set_folded(1, true, cx));
                });
            }
            let walked = rows_walked_for_document_highlights(&editor, &mut cx);
            let lines = editor.read_with(&cx, |state, _| {
                state.last_layout.as_ref().unwrap().lines.len()
            });
            assert!(lines < 100, "{lines} lines");
            // One name in each visible line, all of them in one walk.
            assert_eq!(walked, lines);
        }
    }

    #[gpui::test]
    fn document_highlights_out_of_view_in_a_long_line_get_no_layout(cx: &mut TestAppContext) {
        let names = "name ".repeat(1_000);
        for (text, wrap, scroll) in [
            // Some 50 names in view, below a hundred rows.
            (names.clone(), true, point(px(0.), px(-2_000.))),
            // Shaped around the view.
            (names.clone(), false, point(px(-2_000.), px(0.))),
            // A tab is not one cell wide, so its line is shaped whole.
            (names + "\t", false, point(px(-2_000.), px(0.))),
        ] {
            let (editor, mut cx) = document_highlight_editor(cx, text, wrap);
            editor.update(&mut cx, |state, cx| state.set_scroll_offset(scroll, cx));
            let walked = rows_walked_for_document_highlights(&editor, &mut cx);
            editor.read_with(&cx, |state, _| {
                assert_eq!(state.scroll_offset(), scroll);
                let rows = &state.last_layout.as_ref().unwrap().lines[0].wrapped_lines;
                // One walk, which ends at the last name in view.
                let most = if wrap { rows.len() - 1 } else { 1 };
                assert!(walked <= most, "{walked} of {} rows", rows.len());
            });
        }
    }

    /// Two hints right beside the name in `f(name)`, one on each side of it.
    struct HintsBesideName;

    impl crate::input::InlayHintProvider for HintsBesideName {
        fn inlay_hints(
            &self,
            _: &Rope,
            _: Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> gpui::Task<anyhow::Result<Vec<lsp_types::InlayHint>>> {
            let hint = |column, label: &str, kind| lsp_types::InlayHint {
                position: lsp_types::Position::new(0, column),
                label: lsp_types::InlayHintLabel::String(label.into()),
                kind,
                text_edits: None,
                tooltip: None,
                padding_left: None,
                padding_right: None,
                data: None,
            };
            gpui::Task::ready(Ok(vec![
                hint(2, "'a ", None),
                hint(6, "last:", Some(lsp_types::InlayHintKind::PARAMETER)),
            ]))
        }
    }

    #[gpui::test]
    fn document_highlights_leave_out_the_hints_beside_a_name(cx: &mut TestAppContext) {
        let (editor, mut cx) = document_highlight_editor(cx, "f(name)".into(), false);
        // The left edge and the width of the only highlight.
        let highlight = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                assert_eq!(window.rendered_scene().paths.len(), 1);
                let state = editor.read(cx);
                let (layout, bounds) = (state.last_layout.as_ref().unwrap(), state.input_bounds);
                let highlights = TextElement::<EditorMode>::layout_document_highlights(
                    state, layout, &bounds, bounds, window, cx,
                );
                let [(corners, _)] = &highlights[..] else {
                    panic!("{} highlights", highlights.len());
                };
                let (left, right) = (corners[0].top_left.x, corners[0].top_right.x);
                (left, right - left)
            })
        };
        let (left, width) = highlight(&mut cx);

        editor.update(&mut cx, |state, cx| {
            state.lsp_mut().inlay_hint_provider = Some(Rc::new(HintsBesideName));
            state.refresh(cx);
        });
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
        }
        let (moved, same_width) = highlight(&mut cx);
        assert!(moved > left);
        assert!((same_width - width).abs() < px(0.01), "{same_width}");

        // Away from the name, its highlight is no longer painted.
        editor.update(&mut cx, |state, cx| state.set_selected_range(1..1, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.rendered_scene().paths.is_empty());
        });
    }

    #[gpui::test]
    fn geometric_decorations_use_shaped_wrap_boundaries_and_newline_cells(cx: &mut TestAppContext) {
        let text = "    héllo world héllo world héllo world héllo world\n\nlast";
        let (editor, window) = decoration_editor(cx, text, true);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let first = &layout.lines[0];
            assert!(first.wrapped_lines.len() > 1);
            assert!(first.wrap_indent > px(0.));
            let boundary = first.wrapped_lines[0].len;
            let first_row =
                TextElement::<EditorMode>::layout_range_corners(&(0..boundary), layout).unwrap();
            assert_eq!(
                first_row.len(),
                1,
                "a wrap end must not open the next visual row"
            );
            assert_eq!(first_row[0].top_right.x, first.wrapped_lines[0].width);
            let rest =
                TextElement::<EditorMode>::layout_range_corners(&(boundary..first.len()), layout)
                    .unwrap();
            assert_eq!(rest.len(), first.wrapped_lines.len() - 1);
            assert_eq!(rest[0].top_left.y, layout.visible_top + layout.line_height);
            for (index, corners) in rest.iter().enumerate() {
                assert_eq!(
                    corners.top_right.x,
                    first.wrap_indent + first.wrapped_lines[index + 1].width
                );
                assert_eq!(
                    corners.bottom_left.y - corners.top_left.y,
                    layout.line_height
                );
            }
            let blank_offset = text.find("\n\n").unwrap() + 1;
            let blank = TextElement::<EditorMode>::layout_range_corners(
                &(blank_offset..blank_offset + 1),
                layout,
            )
            .unwrap();
            assert_eq!(blank.len(), 1);
            assert_eq!(
                blank[0].top_right.x - blank[0].top_left.x,
                layout.space_width
            );
            // A later-line decoration cannot paint the first row via saturating_sub.
            let last_offset = text.rfind("last").unwrap();
            let last =
                TextElement::<EditorMode>::layout_range_corners(&(last_offset..text.len()), layout)
                    .unwrap();
            assert_eq!(last.len(), 1);
            assert!(last[0].top_left.y > rest.last().unwrap().top_left.y);
        });
    }

    #[gpui::test]
    fn geometric_decorations_include_crlf_boundaries(cx: &mut TestAppContext) {
        let text = "one\r\ntwo\r\nthree";
        let (editor, window) = decoration_editor(cx, text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.create_range_decorations_collection(
                    vec![
                        RangeDecoration::new(0..8),
                        RangeDecoration::new(3..5),
                        RangeDecoration::new(4..5),
                        RangeDecoration::new(5..8),
                        RangeDecoration::new(9..10),
                    ],
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            // Shaping retains '\r'; only '\n' needs an additional newline cell.
            assert_eq!(layout.lines[0].len(), "one\r".len());
            assert_eq!(layout.visible_line_byte_offsets, vec![0, 5, 10]);
            let spanning =
                TextElement::<EditorMode>::layout_range_corners(&(0..8), layout).unwrap();
            assert_eq!(spanning.len(), 2);
            for range in [3..5, 4..5, 9..10] {
                let corners =
                    TextElement::<EditorMode>::layout_range_corners(&range, layout).unwrap();
                assert_eq!(corners.len(), 1);
                assert!(corners[0].top_right.x > corners[0].top_left.x);
            }
            let (fills, frames) = TextElement::new(editor.clone()).layout_range_decorations(
                layout,
                &state.input_bounds,
                window,
                state.input_bounds,
                cx,
            );
            assert!(fills.is_empty());
            assert_eq!(frames.len(), 5);
        });
    }

    #[gpui::test]
    fn gutter_decorations_reserve_a_strip_and_mark_lines_and_boundaries(cx: &mut TestAppContext) {
        let text = "one\ntwo\nthree\nfour";
        let (editor, window) = decoration_editor(cx, text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let gutter_width = |cx: &App| {
                editor
                    .read(cx)
                    .last_layout
                    .as_ref()
                    .unwrap()
                    .line_number_width
            };
            window.draw(cx).clear(cx);
            let without = gutter_width(cx);
            let collection = editor.update(cx, |state, cx| {
                state.create_gutter_decorations_collection(Vec::new(), cx)
            });
            window.draw(cx).clear(cx);
            assert_eq!(
                gutter_width(cx),
                without + px(3.) + GUTTER_DECORATION_GAP,
                "an empty collection still reserves the strip"
            );

            let two = text.find("two").unwrap();
            let four = text.find("four").unwrap();
            collection.set(
                vec![
                    GutterDecoration::new(two..four).with_color(gpui::red()),
                    GutterDecoration::new(four..four),
                    GutterDecoration::new(text.len()..text.len()),
                ],
                cx,
            );
            window.draw(cx).clear(cx);
            {
                let state = editor.read(cx);
                let rows: Vec<_> = state
                    .extras
                    .gutter_decorations(0..usize::MAX)
                    .into_iter()
                    .map(|decoration| {
                        decoration_rows(&state.text, &state.display_map, decoration.range())
                    })
                    .collect();
                // A range ending at a line's start leaves that line alone, and the
                // end of a document without a final newline is below its last line.
                assert_eq!(
                    rows,
                    vec![
                        DecorationRows::Lines {
                            rows: 1..3,
                            folded_start: false
                        },
                        DecorationRows::Boundary(3),
                        DecorationRows::Boundary(4),
                    ]
                );
                let layout = state.last_layout.as_ref().unwrap();
                let line_height = layout.line_height;
                let bounds = state.input_bounds;
                let marks = TextElement::new(editor.clone()).layout_gutter_decorations(
                    bounds.origin.x,
                    &bounds,
                    &bounds,
                    layout,
                    None,
                    cx,
                );
                assert_eq!(
                    marks[0].bounds,
                    Bounds::new(
                        point(bounds.origin.x, bounds.origin.y + line_height),
                        size(px(3.), line_height * 2.)
                    )
                );
                assert_eq!(marks[0].background, gpui::red().into());
                assert_eq!(
                    marks[1].bounds.center().y,
                    bounds.origin.y + line_height * 3.
                );
                assert_eq!(
                    marks[2].bounds.center().y,
                    bounds.origin.y + line_height * 4.
                );
            }

            collection.dispose(cx);
            window.draw(cx).clear(cx);
            assert_eq!(gutter_width(cx), without, "no collection, no strip");
        });
    }

    #[gpui::test]
    fn a_folded_line_shows_its_placeholder_right_after_the_text_and_unfolds_on_click(
        cx: &mut TestAppContext,
    ) {
        let text = "top {\nhidden\n}\nlast";
        let (editor, window) = decoration_editor(cx, text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let drawn = Rc::new(std::cell::RefCell::new(Vec::new()));
        let at = cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                let drawn = drawn.clone();
                let renderer: FoldPlaceholderRenderer = Rc::new(move |line| {
                    drawn.borrow_mut().push(line);
                    div().w(px(20.)).h(px(10.)).into_any_element()
                });
                state.set_fold_placeholder_renderer(Some(renderer), cx);
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 3)], cx);
            });
            window.draw(cx).clear(cx);
            assert!(drawn.borrow().is_empty(), "no placeholder for an open fold");

            editor.update(cx, |state, _| state.display_map.set_folded(0, true));
            window.draw(cx).clear(cx);
            assert_eq!(*drawn.borrow(), vec![0]);

            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let line = layout.line(0).unwrap();
            let end = state.input_bounds.origin.x
                + layout.line_number_width
                + line.wrapped_lines[0].width;
            point(
                end + px(10.),
                state.input_bounds.origin.y + layout.line_height.half(),
            )
        });

        // The 10 px placeholder sits in the middle of the row; the row's top
        // edge above it is still text.
        let above = point(at.x, at.y - px(6.));
        cx.simulate_mouse_down(above, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|_, cx| assert!(editor.read(cx).display_map.is_folded_at(0)));
        cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|_, cx| assert!(!editor.read(cx).display_map.is_folded_at(0)));
    }

    #[gpui::test]
    fn gutter_decorations_starting_in_a_fold_mark_its_row_and_the_rest(cx: &mut TestAppContext) {
        let text = "top\nhidden one\nhidden two\nend\nlast";
        let (editor, window) = decoration_editor(cx, text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let hidden = 4..text.find("end").unwrap();
            let into_end = 4..text.find("last").unwrap();
            let boundary = text.find("hidden two").unwrap();
            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 3)], cx);
                state.display_map.set_folded(0, true);
                state.create_gutter_decorations_collection(
                    vec![
                        GutterDecoration::new(hidden)
                            .with_color(gpui::red())
                            .with_folded_color(gpui::blue()),
                        GutterDecoration::new(into_end)
                            .with_color(gpui::red())
                            .with_folded_color(gpui::blue()),
                        GutterDecoration::new(boundary..boundary),
                        GutterDecoration::new(0..text.len()),
                    ],
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let rows: Vec<_> = state
                .extras
                .gutter_decorations(0..usize::MAX)
                .into_iter()
                .map(|decoration| {
                    decoration_rows(&state.text, &state.display_map, decoration.range())
                })
                .collect();
            // Rows 0, 1 and 2 show "top" (the fold), "end" and "last".
            let lines =
                |rows: Range<usize>, folded_start| DecorationRows::Lines { rows, folded_start };
            assert_eq!(
                rows,
                vec![
                    lines(0..1, true),
                    lines(0..2, true),
                    lines(0..1, true),
                    lines(0..3, false),
                ]
            );
            let layout = state.last_layout.as_ref().unwrap();
            let line_height = layout.line_height;
            let bounds = state.input_bounds;
            let marks = TextElement::new(editor.clone()).layout_gutter_decorations(
                bounds.origin.x,
                &bounds,
                &bounds,
                layout,
                None,
                cx,
            );
            let colors: Vec<_> = marks.iter().map(|mark| mark.background).collect();
            assert_eq!(
                colors[..3],
                [gpui::blue().into(), gpui::blue().into(), gpui::red().into()],
                "the fold's row takes the folded color and the rest of the range its own"
            );
            assert_eq!(marks[0].bounds.size.height, line_height);
            assert_eq!(marks[2].bounds.top(), bounds.origin.y + line_height);
            assert_eq!(marks[2].bounds.size.height, line_height);
        });
    }

    #[gpui::test]
    fn gutter_decorations_only_lay_out_the_visible_rows(cx: &mut TestAppContext) {
        let text = "x\n".repeat(100);
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let line = |n: usize| n * 2;
            editor.update(cx, |state, cx| {
                let mut decorations: Vec<_> = (0..100)
                    .map(|n| GutterDecoration::new(line(n)..line(n + 1)))
                    .collect();
                decorations.push(GutterDecoration::new(line(40)..line(40)));
                state.create_gutter_decorations_collection(decorations, cx);
            });
            window.draw(cx).clear(cx);
            editor.update(cx, |state, cx| {
                let height = state.last_layout.as_ref().unwrap().line_height;
                state.set_scroll_offset(point(px(0.), -height * 40.), cx);
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            assert_eq!(layout.visible_range.start, 40);
            let span = visible_buffer_span(&state.text, &state.display_map, &layout.visible_range);
            let found = state.extras.gutter_decorations(span.start..span.end + 1);
            assert!(found.len() < 20, "queried {} of 101 marks", found.len());
            assert!(
                found
                    .iter()
                    .any(|decoration| decoration.range() == &(line(40)..line(40))),
                "a boundary at the first visible line's start is found"
            );
            assert!(
                found
                    .iter()
                    .all(|decoration| decoration.range().start >= line(39))
            );

            // Prepaint keeps `bounds.origin.y` unscrolled and translates rows via `display_row_y`.
            let marks = TextElement::new(editor.clone()).layout_gutter_decorations(
                state.input_bounds.origin.x,
                &state.input_bounds,
                &state.input_bounds,
                layout,
                None,
                cx,
            );
            assert!(!marks.is_empty() && marks.len() <= found.len());
            assert!(marks.iter().all(|mark| {
                mark.bounds.bottom() >= state.input_bounds.top()
                    && mark.bounds.top() <= state.input_bounds.bottom()
            }));
        });
    }

    #[gpui::test]
    fn default_decoration_collections_address_no_editor(cx: &mut TestAppContext) {
        assert_eq!(GutterDecoration::default().range(), &(0..0));
        assert_eq!(
            OverviewRulerDecoration::default().lane(),
            OverviewRulerLane::Center
        );
        cx.update(|cx| {
            let gutter = GutterDecorationCollection::default();
            gutter.set(vec![GutterDecoration::new(0..1)], cx);
            gutter.append(vec![GutterDecoration::new(1..2)], cx);
            assert!(gutter.get_ranges(cx).is_empty());
            gutter.clear(cx);
            gutter.dispose(cx);

            let ruler = OverviewRulerDecorationCollection::default();
            ruler.set(vec![OverviewRulerDecoration::new(0..1)], cx);
            assert!(ruler.get_ranges(cx).is_empty());
            ruler.dispose(cx);
        });
    }

    #[gpui::test]
    fn overview_ruler_marks_follow_the_content_height_and_merge(cx: &mut TestAppContext) {
        let text = "x\n".repeat(99) + "x";
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let line = |n: usize| n * 2;
            let (green, red, blue) = (gpui::green(), gpui::red(), gpui::blue());
            editor.update(cx, |state, cx| {
                state.create_overview_ruler_decorations_collection(
                    vec![
                        OverviewRulerDecoration::new(line(0)..line(50))
                            .with_lane(OverviewRulerLane::Left)
                            .with_color(green),
                        OverviewRulerDecoration::new(line(80)..line(80))
                            .with_lane(OverviewRulerLane::Left)
                            .with_color(red),
                        OverviewRulerDecoration::new(line(50)..line(60))
                            .with_lane(OverviewRulerLane::Left)
                            .with_color(green),
                        OverviewRulerDecoration::new(line(10)..line(11)).with_color(blue),
                    ],
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let snapshot = state.editor_scrollbar_snapshot.get().unwrap();
            let layout = &snapshot.layout;
            let content_height = layout.scroll_size.height + layout.bounds.size.height
                - layout.scroll_viewport_size.height;
            assert!(content_height > layout.bounds.size.height);
            let y = |row: usize| {
                layout.bounds.top()
                    + (snapshot.padding_top + snapshot.line_height * row as f32)
                        * (layout.bounds.size.height / content_height)
            };
            let track_left = layout.bounds.right() - Scrollbar::width();
            let third = Scrollbar::width() / 3.;

            let marks = layout_overview_ruler(state, &snapshot, Scrollbar::width());
            assert_eq!(marks.len(), 3, "touching marks of one color merge");
            // Left lane, in document order: the merged run, then the boundary.
            assert_eq!(
                marks[0].bounds,
                Bounds::new(point(track_left, y(0)), size(third, y(60) - y(0)))
            );
            assert_eq!(marks[0].background, green.into());
            assert_eq!(marks[1].bounds.size.height, MIN_OVERVIEW_RULER_MARK_HEIGHT);
            assert!((marks[1].bounds.center().y - y(80)).abs() < px(0.01));
            assert_eq!(marks[1].background, red.into());
            // The center lane is the default.
            assert_eq!(marks[2].bounds.left(), track_left + third);
            assert_eq!(marks[2].bounds.size.height, MIN_OVERVIEW_RULER_MARK_HEIGHT);

            // A wider themed track moves and widens the lanes with it.
            let wide = layout_overview_ruler(state, &snapshot, px(21.));
            assert_eq!(wide[0].bounds.left(), layout.bounds.right() - px(21.));
            assert_eq!(wide[0].bounds.size.width, px(7.));
        });
    }

    #[gpui::test]
    fn overview_ruler_marks_follow_a_left_scrollbar(cx: &mut TestAppContext) {
        let text = "x\n".repeat(99) + "x";
        let (editor, window) = decoration_editor(cx, &text, false);
        let presented = Rc::new(std::cell::Cell::new(None));
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.create_overview_ruler_decorations_collection(
                    vec![
                        OverviewRulerDecoration::new(0..10)
                            .with_lane(OverviewRulerLane::Left)
                            .with_color(gpui::green()),
                    ],
                    cx,
                );
                state.set_scrollbar_placement(ScrollbarPlacement::BottomLeft, cx);
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let snapshot = state.editor_scrollbar_snapshot.get().unwrap();
            let marks = layout_overview_ruler(state, &snapshot, Scrollbar::width());
            assert_eq!(marks.len(), 1);
            assert_eq!(marks[0].bounds.left(), snapshot.layout.bounds.left());
            assert_eq!(marks[0].bounds.size.width, Scrollbar::width() / 3.);

            editor.update(cx, |state, _| {
                let presented = presented.clone();
                state.set_scrollbar_renderer(Some(Rc::new(move |context, _, _| {
                    presented.set(Some(context.placement()));
                    Scrollbar::vertical(&context).into_any_element()
                })));
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(presented.get(), Some(ScrollbarPlacement::BottomLeft));
    }

    #[gpui::test]
    fn overview_ruler_marks_follow_edits_folds_and_new_decorations(cx: &mut TestAppContext) {
        let text = "x\n".repeat(99) + "x";
        let (editor, window) = decoration_editor(cx, &text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let line = |n: usize| n * 2;
            let ruler = editor.update(cx, |state, cx| {
                state.create_overview_ruler_decorations_collection(
                    vec![OverviewRulerDecoration::new(line(50)..line(51))],
                    cx,
                )
            });
            let top = |window: &mut Window, cx: &mut App| {
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let snapshot = state.editor_scrollbar_snapshot.get().unwrap();
                let marks = layout_overview_ruler(state, &snapshot, Scrollbar::width());
                assert_eq!(marks.len(), 1);
                marks[0].bounds.top()
            };
            let start = top(window, cx);
            assert_eq!(top(window, cx), start, "nothing changed, nothing moves");

            editor.update(cx, |state, cx| {
                state.replace_text_in_range(Some(0..0), &"y\n".repeat(10), window, cx)
            });
            let edited = top(window, cx);
            assert!(
                edited > start,
                "ten lines inserted above move the mark down"
            );

            editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 30)], cx);
                state.display_map.set_folded(0, true);
                cx.notify();
            });
            let folded = top(window, cx);
            assert!(folded < edited, "folding rows above moves the mark up");

            ruler.set(vec![OverviewRulerDecoration::new(line(90)..line(91))], cx);
            assert!(
                top(window, cx) > folded,
                "new decorations replace the old marks"
            );
        });
    }

    #[gpui::test]
    fn geometric_decorations_project_folds_without_changing_tracked_ranges(
        cx: &mut TestAppContext,
    ) {
        let text = "top\nhidden one\nhidden two\nend\nlast";
        let (editor, window) = decoration_editor(cx, text, false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let hidden = 4..text.find("end").unwrap();
            let collection = editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(vec![FoldRange::new(0, 3)], cx);
                state.display_map.set_folded(0, true);
                state.create_range_decorations_collection(
                    vec![RangeDecoration::new(hidden.clone())],
                    cx,
                )
            });
            window.draw(cx).clear(cx);
            {
                let state = editor.read(cx);
                let layout = state.last_layout.as_ref().unwrap();
                assert_eq!(layout.visible_buffer_lines, vec![0, 3, 4]);
                assert!(TextElement::<EditorMode>::layout_range_corners(&hidden, layout).is_none());
                let (_, frames) = TextElement::new(editor.clone()).layout_range_decorations(
                    layout,
                    &state.input_bounds,
                    window,
                    state.input_bounds,
                    cx,
                );
                assert!(frames.is_empty());
                let spanning =
                    TextElement::<EditorMode>::layout_range_corners(&(0..text.len()), layout)
                        .unwrap();
                assert_eq!(spanning.len(), 3);
                assert_eq!(spanning[1].top_left.y, spanning[0].bottom_left.y);
            }
            assert_eq!(collection.get_ranges(cx), vec![hidden.clone()]);
            editor.update(cx, |state, cx| {
                state.display_map.set_folded(0, false);
                cx.notify();
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let layout = state.last_layout.as_ref().unwrap();
            let revealed =
                TextElement::<EditorMode>::layout_range_corners(&hidden, layout).unwrap();
            assert_eq!(revealed.len(), 2);
            assert_eq!(collection.get_ranges(cx), vec![hidden]);
        });
    }

    #[gpui::test]
    fn geometric_decorations_track_edits_history_replacement_and_owner_lifetime(
        cx: &mut TestAppContext,
    ) {
        let (editor, window) = decoration_editor(cx, "abc def", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let (first, second) = editor.update(cx, |state, cx| {
                (
                    state.create_range_decorations_collection(vec![RangeDecoration::new(4..7)], cx),
                    state.create_range_decorations_collection(vec![RangeDecoration::new(0..3)], cx),
                )
            });
            editor.update(cx, |state, cx| {
                state.set_selected_range(0..0, cx);
                state.replace_text_in_range(None, "\n", window, cx);
            });
            assert_eq!(first.get_ranges(cx), vec![5..8]);
            editor.update(cx, |state, cx| state.undo(&Undo, window, cx));
            assert_eq!(first.get_ranges(cx), vec![4..7]);
            editor.update(cx, |state, cx| state.redo(&Redo, window, cx));
            assert_eq!(first.get_ranges(cx), vec![5..8]);
            first.clear(cx);
            assert_eq!(second.get_ranges(cx), vec![1..4]);
            first.append(vec![RangeDecoration::new(5..8)], cx);
            editor.update(cx, |state, cx| state.replace_all("formatted", window, cx));
            assert_eq!(first.get_ranges(cx), vec![0..9]);
            editor.update(cx, |state, cx| state.undo(&Undo, window, cx));
            // Annotations are transformed, not snapshotted in undo history.
            assert_eq!(first.get_ranges(cx), vec![0..8]);
            editor.update(cx, |state, cx| state.set_value("new", window, cx));
            assert_eq!(first.get_ranges(cx), vec![0..3]);
            let clone = first.clone();
            first.dispose(cx);
            clone.append(vec![RangeDecoration::new(0..1)], cx);
            assert!(clone.get_ranges(cx).is_empty());
            assert_eq!(second.get_ranges(cx), vec![0..3]);
            editor.update(cx, |state, cx| state.set_value("", window, cx));
            assert!(second.get_ranges(cx).is_empty());
            window.draw(cx).clear(cx);
        });
    }

    #[test]
    fn frame_outline_is_continuous_across_different_line_widths() {
        let corners = [
            Corners {
                top_left: point(px(2.), px(0.)),
                top_right: point(px(20.), px(0.)),
                bottom_left: point(px(2.), px(10.)),
                bottom_right: point(px(20.), px(10.)),
            },
            Corners {
                top_left: point(px(0.), px(10.)),
                top_right: point(px(12.), px(10.)),
                bottom_left: point(px(0.), px(20.)),
                bottom_right: point(px(12.), px(20.)),
            },
        ];

        assert_eq!(
            frame_outline_points(&corners),
            vec![
                point(px(2.), px(0.)),
                point(px(20.), px(0.)),
                point(px(20.), px(10.)),
                point(px(12.), px(10.)),
                point(px(12.), px(20.)),
                point(px(0.), px(20.)),
                point(px(0.), px(10.)),
                point(px(2.), px(10.)),
                point(px(2.), px(0.)),
            ]
        );
    }

    #[test]
    fn frame_outline_keeps_horizontal_space_between_the_stroke_and_text() {
        let corners = [Corners {
            top_left: point(px(2.), px(0.)),
            top_right: point(px(20.), px(0.)),
            bottom_left: point(px(2.), px(10.)),
            bottom_right: point(px(20.), px(10.)),
        }];

        assert_eq!(
            pad_frame_corners(&corners, px(1.)),
            vec![Corners {
                top_left: point(px(1.), px(0.)),
                top_right: point(px(21.), px(0.)),
                bottom_left: point(px(1.), px(10.)),
                bottom_right: point(px(21.), px(10.)),
            }]
        );

        let points = frame_outline_points(&corners);
        assert_eq!(points.first(), points.last());
    }

    #[test]
    fn frame_outline_stroke_is_aligned_to_physical_pixels_at_each_scale_factor() {
        let points = vec![point(px(0.2), px(1.8)), point(px(10.7), px(20.3))];

        for (scale_factor, expected_width, expected_points) in [
            (
                1.,
                px(1.),
                vec![point(px(0.5), px(1.5)), point(px(10.5), px(20.5))],
            ),
            (
                1.5,
                px(2. / 3.),
                vec![
                    point(px(1. / 3.), px(5. / 3.)),
                    point(px(11.), px(61. / 3.)),
                ],
            ),
            (
                2.,
                px(1.),
                vec![point(px(0.), px(2.)), point(px(10.5), px(20.5))],
            ),
        ] {
            let (width, snapped) = snap_frame_outline(&points, px(1.), scale_factor);
            assert_eq!(width, expected_width);
            assert_eq!(snapped, expected_points);
        }
    }

    #[test]
    fn frame_outline_keeps_its_vertical_edges_inside_the_content_mask() {
        let points = vec![
            point(px(9.5), px(2.5)),
            point(px(20.5), px(2.5)),
            point(px(20.5), px(10.5)),
            point(px(9.5), px(10.5)),
            point(px(9.5), px(2.5)),
        ];
        let mask = Bounds::new(point(px(10.), px(0.)), size(px(10.), px(20.)));

        assert_eq!(
            clamp_frame_to_content_mask(points.clone(), px(1.), mask),
            vec![
                point(px(10.5), px(2.5)),
                point(px(19.5), px(2.5)),
                point(px(19.5), px(10.5)),
                point(px(10.5), px(10.5)),
                point(px(10.5), px(2.5)),
            ]
        );

        // Wholly beside the mask, both edges would meet in one line inside it.
        for offset in [px(-11.), px(11.)] {
            let points = points.iter().map(|p| point(p.x + offset, p.y)).collect();
            assert!(clamp_frame_to_content_mask(points, px(1.), mask).is_empty());
        }
    }

    #[test]
    fn test_plain_text_decorations_include_unstyled_gaps() {
        let decoration = HighlightStyle {
            background_color: Some(gpui::red()),
            ..Default::default()
        };
        let styles = compose_decorations(Vec::new(), [(2..5, decoration)], 0..10).unwrap();

        assert_eq!(
            styles
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..2, 2..5, 5..10]
        );
        assert_eq!(styles[0].1, HighlightStyle::default());
        assert_eq!(styles[1].1.background_color, Some(gpui::red()));
        assert_eq!(styles[2].1, HighlightStyle::default());
    }

    #[test]
    fn test_first_decoration_collection_has_precedence() {
        let first = [TextDecoration::new(
            0..4,
            HighlightStyle {
                background_color: Some(gpui::red()),
                ..Default::default()
            },
        )];
        let second = [TextDecoration::new(
            0..4,
            HighlightStyle {
                background_color: Some(gpui::blue()),
                ..Default::default()
            },
        )];

        let styles =
            compose_decoration_collections(Vec::new(), [&first[..], &second[..]], 0..4).unwrap();

        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].1.background_color, Some(gpui::red()));
    }

    #[test]
    fn test_decorations_override_syntax_highlights() {
        let syntax = vec![(
            0..8,
            HighlightStyle {
                color: Some(gpui::blue()),
                ..Default::default()
            },
        )];
        let decoration = HighlightStyle {
            color: Some(gpui::red()),
            font_style: Some(gpui::FontStyle::Italic),
            ..Default::default()
        };

        let styles = compose_decorations(syntax, [(2..6, decoration)], 0..8).unwrap();

        assert_eq!(styles[1].0, 2..6);
        assert_eq!(styles[1].1.color, Some(gpui::red()));
        assert_eq!(styles[1].1.font_style, Some(gpui::FontStyle::Italic));
    }

    #[test]
    fn later_highlight_layer_wins_over_earlier_one() {
        let syntax = HighlightStyle {
            color: Some(gpui::blue()),
            font_weight: Some(gpui::FontWeight::BOLD),
            ..Default::default()
        };
        let decoration = HighlightStyle {
            color: Some(gpui::red()),
            ..Default::default()
        };

        let styles = combine_highlights([(0..8, syntax)], [(2..6, decoration)]);

        assert_eq!(styles.len(), 3);
        assert_eq!(styles[0], (0..2, syntax));
        assert_eq!(styles[1].0, 2..6);
        assert_eq!(styles[1].1.color, Some(gpui::red()));
        assert_eq!(styles[1].1.font_weight, Some(gpui::FontWeight::BOLD));
        assert_eq!(styles[2], (6..8, syntax));

        // Precedence follows the order layers are passed in, not where a
        // layer starts: the later, wider layer wins over the earlier one.
        let wider = HighlightStyle {
            color: Some(gpui::green()),
            ..Default::default()
        };
        let styles = combine_highlights([], [(2..6, decoration), (0..8, wider)]);
        assert!(
            styles
                .iter()
                .all(|(_, style)| style.color == Some(gpui::green()))
        );
    }

    #[test]
    fn decoration_color_is_stable_across_compositions() {
        // Each syntax run contributes an active style id, so the ids in a
        // composition change with the number of runs before the decoration.
        // GPUI folds those ids from a `HashSet`; with a syntax color and a
        // decoration color over the same bytes, the winner depends on hash
        // order. Varying the run count changes the active id pair, and an
        // identical composition must always produce the same color.
        let syntax_style = HighlightStyle {
            color: Some(gpui::blue()),
            ..Default::default()
        };
        let decoration = HighlightStyle {
            color: Some(gpui::red()),
            ..Default::default()
        };

        for run_count in 1..=512 {
            let syntax = (0..run_count)
                .map(|ix| (ix..ix + 1, syntax_style))
                .collect::<Vec<_>>();
            let decorated_at = run_count - 1;
            let styles = compose_decorations(
                syntax,
                [(decorated_at..decorated_at + 1, decoration)],
                0..run_count,
            )
            .unwrap();
            let decorated = styles
                .iter()
                .find(|(range, _)| range.contains(&decorated_at))
                .expect("decorated run");
            assert_eq!(
                decorated.1.color,
                Some(gpui::red()),
                "run_count = {run_count}"
            );
        }
    }

    #[test]
    fn test_editor_scrollbar_layout_uses_current_scroll_size() {
        let input_bounds = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(80.)));
        let paddings = Edges {
            top: px(2.),
            right: px(3.),
            bottom: px(5.),
            left: px(7.),
        };

        let layout = EditorScrollbarLayout::new(
            input_bounds,
            px(40.),
            size(px(1000.), px(200.)),
            paddings,
            ScrollbarPlacement::BottomRight,
        );

        assert_eq!(
            layout.bounds,
            Bounds::new(point(px(51.), px(18.)), size(px(262.), px(87.)))
        );
        assert_eq!(layout.scroll_size, size(px(972.), px(200.)));
        assert_eq!(layout.scroll_viewport_size, size(px(262.), px(80.)));

        let layout_without_gutter = EditorScrollbarLayout::new(
            input_bounds,
            px(0.),
            size(px(500.), px(120.)),
            paddings,
            ScrollbarPlacement::BottomRight,
        );

        assert_eq!(
            layout_without_gutter.bounds,
            Bounds::new(point(px(10.), px(18.)), size(px(303.), px(87.)))
        );
        assert_eq!(layout_without_gutter.scroll_size, size(px(513.), px(120.)));
        assert_eq!(
            layout_without_gutter.scroll_viewport_size,
            size(px(303.), px(80.))
        );
    }

    #[test]
    fn test_editor_scrollbar_layout_on_the_left_covers_the_gutter() {
        let input_bounds = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(80.)));
        let paddings = Edges {
            top: px(2.),
            right: px(3.),
            bottom: px(5.),
            left: px(7.),
        };

        let layout = EditorScrollbarLayout::new(
            input_bounds,
            px(40.),
            size(px(1000.), px(200.)),
            paddings,
            ScrollbarPlacement::BottomLeft,
        );

        assert_eq!(
            layout.bounds,
            Bounds::new(point(px(3.), px(18.)), size(px(310.), px(87.)))
        );
        assert_eq!(layout.scroll_size, size(px(1020.), px(200.)));
        assert_eq!(
            EditorScrollbarLayout::new(
                input_bounds,
                px(40.),
                size(px(1000.), px(200.)),
                paddings,
                ScrollbarPlacement::TopLeft,
            ),
            layout
        );
    }

    #[test]
    fn test_editor_gutter_covers_the_complete_fixed_column() {
        let input_bounds = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(80.)));

        assert_eq!(
            editor_gutter_bounds(
                input_bounds,
                px(48.),
                px(16.),
                Edges {
                    top: px(2.),
                    right: px(3.),
                    bottom: px(5.),
                    left: px(7.),
                },
                Side::Left,
            ),
            Bounds::new(point(px(3.), px(18.)), size(px(55.), px(103.)))
        );
        assert_eq!(
            editor_gutter_bounds(
                input_bounds,
                px(48.),
                px(16.),
                Edges {
                    top: px(2.),
                    right: px(3.),
                    bottom: px(5.),
                    left: px(7.),
                },
                Side::Right,
            ),
            Bounds::new(point(px(262.), px(18.)), size(px(51.), px(103.)))
        );
    }

    #[test]
    fn test_vertical_scroll_offset_is_clamped_to_current_viewport() {
        assert_eq!(
            clamp_vertical_scroll_offset(px(-260.), px(340.), px(160.)),
            px(-180.)
        );
        assert_eq!(
            clamp_vertical_scroll_offset(px(-40.), px(340.), px(160.)),
            px(-40.)
        );
        assert_eq!(
            clamp_vertical_scroll_offset(px(20.), px(340.), px(160.)),
            px(0.)
        );
        assert_eq!(
            clamp_vertical_scroll_offset(px(-40.), px(100.), px(160.)),
            px(0.)
        );
    }

    #[test]
    fn test_runs_for_range() {
        let run = TextRun {
            len: 0,
            font: gpui::font(".SystemUIFont"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        // use hello this-is-test
        let runs = vec![
            // use
            TextRun {
                len: 3,
                ..run.clone()
            },
            // \s
            TextRun {
                len: 1,
                ..run.clone()
            },
            // hello
            TextRun {
                len: 5,
                ..run.clone()
            },
            // \s
            TextRun {
                len: 1,
                ..run.clone()
            },
            // this-is-test
            TextRun { len: 12, ..run },
        ];

        #[track_caller]
        fn assert_runs(actual: Vec<TextRun>, expected: &[usize]) {
            let left = actual.iter().map(|run| run.len).collect::<Vec<_>>();
            assert_eq!(left, expected);
        }

        assert_runs(runs_for_range(&runs, 0, &(0..0)), &[]);
        assert_runs(runs_for_range(&runs, 0, &(0..100)), &[3, 1, 5, 1, 12]);

        assert_runs(runs_for_range(&runs, 0, &(0..6)), &[3, 1, 2]);
        assert_runs(runs_for_range(&runs, 0, &(1..6)), &[2, 1, 2]);
        assert_runs(runs_for_range(&runs, 0, &(3..10)), &[1, 5, 1]);
        assert_runs(runs_for_range(&runs, 0, &(5..8)), &[3]);
        assert_runs(runs_for_range(&runs, 3, &(0..3)), &[1, 2]);
        assert_runs(runs_for_range(&runs, 3, &(2..10)), &[4, 1, 3]);
        assert_runs(runs_for_range(&runs, 9, &(0..8)), &[1, 7]);
    }

    #[test]
    fn indexed_runs_match_a_scan_from_the_first_run() {
        let lens = [3, 0, 1, 5, 0, 0, 1, 12, 7, 0, 2];
        let runs: Vec<TextRun> = lens
            .iter()
            .map(|&len| TextRun {
                len,
                font: gpui::font(".SystemUIFont"),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect();
        let total: usize = lens.iter().sum();
        let index = RunIndex::new(&runs);
        let lens = |runs: Vec<TextRun>| runs.iter().map(|run| run.len).collect::<Vec<_>>();
        for line_offset in 0..=total {
            for start in 0..=total + 2 {
                for end in start..=total + 2 {
                    assert_eq!(
                        lens(index.runs_for_range(line_offset, &(start..end))),
                        lens(runs_for_range(&runs, line_offset, &(start..end))),
                        "offset {line_offset}, range {start}..{end}"
                    );
                }
            }
        }
        assert!(RunIndex::new(&[]).runs_for_range(4, &(0..3)).is_empty());
    }

    #[test]
    fn test_split_runs_preserve_ime_underline_across_highlight_boundaries() {
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(gpui::black()),
            wavy: false,
        };

        let runs = [0..4, 4..10]
            .into_iter()
            .flat_map(|range| {
                split_run_for_ime_underline(
                    TextStyle::default().to_run(range.len()),
                    range,
                    Some(2..7),
                    Some(underline),
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(
            runs.iter()
                .map(|run| (run.len, run.underline.is_some()))
                .collect::<Vec<_>>(),
            vec![(2, false), (2, true), (3, true), (3, false)]
        );
    }

    #[test]
    fn test_split_run_applies_ime_underline_without_highlighting() {
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(gpui::black()),
            wavy: false,
        };

        let runs = split_run_for_ime_underline(
            TextStyle::default().to_run(10),
            0..10,
            Some(2..7),
            Some(underline),
        );

        assert_eq!(
            runs.iter()
                .map(|run| (run.len, run.underline.is_some()))
                .collect::<Vec<_>>(),
            vec![(2, false), (5, true), (3, false)]
        );
        assert!(
            split_run_for_ime_underline(TextStyle::default().to_run(0), 0..0, None, None)
                .is_empty()
        );
    }

    #[test]
    fn test_masked_ime_underline_splits_on_mask_char_boundaries() {
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(gpui::black()),
            wavy: false,
        };
        let text = Rope::from("abcdef");
        let mask_len = MASK_CHAR.len_utf8();

        assert_eq!(
            ime_marked_display_range(&text, Some(4..6), false),
            Some(4..6)
        );
        assert_eq!(ime_marked_display_range(&text, None, true), None);
        assert_eq!(
            ime_marked_display_range(&text, Some(4..6), true),
            Some(4 * mask_len..6 * mask_len)
        );

        let display_text = MASK_CHAR.to_string().repeat(text.chars().count());
        let runs = split_run_for_ime_underline(
            TextStyle::default().to_run(display_text.len()),
            0..display_text.len(),
            ime_marked_display_range(&text, Some(4..6), true),
            Some(underline),
        );

        let mut offset = 0;
        for run in &runs {
            assert!(display_text.is_char_boundary(offset));
            offset += run.len;
        }
        assert_eq!(offset, display_text.len());
    }

    #[test]
    fn test_placeholder_line_runs() {
        let run = TextRun {
            len: 0,
            font: gpui::font(".SystemUIFont"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let runs = vec![
            TextRun {
                len: 2,
                ..run.clone()
            },
            TextRun {
                len: 2,
                ..run.clone()
            },
            TextRun { len: 1, ..run },
        ];

        let placeholder_runs = placeholder_line_runs("ab\n\nc", &runs);

        let lines = placeholder_runs
            .iter()
            .map(|(line, _)| *line)
            .collect::<Vec<_>>();
        assert_eq!(lines, vec!["ab", "", "c"]);

        let run_lengths = placeholder_runs
            .iter()
            .map(|(_, line_runs)| line_runs.iter().map(|run| run.len).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(run_lengths, vec![vec![2], vec![], vec![1]]);
    }

    #[test]
    fn test_align_runs_to_char_boundaries() {
        let run = TextRun {
            len: 0,
            font: gpui::font(".SystemUIFont"),
            color: gpui::blue(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = |lens: &[usize]| {
            lens.iter()
                .map(|&len| TextRun { len, ..run.clone() })
                .collect::<Vec<_>>()
        };
        let lens = |runs: &[TextRun]| runs.iter().map(|run| run.len).collect::<Vec<_>>();

        // "你好，世界" is 15 bytes; boundaries at 0, 3, 6, 9, 12, 15.
        let text = "你好，世界";

        // Aligned runs pass through untouched.
        assert_eq!(align_runs_to_char_boundaries(text, &runs(&[3, 12])), None);

        // A mid-char boundary (4) snaps up to the next boundary (6).
        let aligned = align_runs_to_char_boundaries(text, &runs(&[4, 11])).unwrap();
        assert_eq!(lens(&aligned), vec![6, 9]);

        // Several boundaries inside the same char collapse into one run.
        let aligned = align_runs_to_char_boundaries(text, &runs(&[1, 1, 13])).unwrap();
        assert_eq!(lens(&aligned), vec![3, 12]);

        // Overshooting runs are capped at the text length.
        let aligned = align_runs_to_char_boundaries(text, &runs(&[3, 20])).unwrap();
        assert_eq!(lens(&aligned), vec![3, 12]);

        // Undershooting runs keep the shortfall (the tail is left unshaped,
        // matching `runs_for_range` clipping).
        assert_eq!(align_runs_to_char_boundaries(text, &runs(&[3, 3])), None);
    }

    #[test]
    fn test_clip_styles_to_ranges() {
        let style = HighlightStyle::default();
        let styles = vec![(0..4, style), (4..10, style), (12..20, style)];

        // Ranges with a gap (a folded region) drop the gap coverage and split
        // styles that span a range edge.
        let clipped = clip_styles_to_ranges(styles.clone(), &[2..6, 14..18]);
        assert_eq!(
            clipped
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![2..4, 4..6, 14..18]
        );

        // Styles fully inside the ranges are unchanged.
        let clipped = clip_styles_to_ranges(styles.clone(), &[0..20]);
        assert_eq!(
            clipped
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..4, 4..10, 12..20]
        );

        // A single style spanning several ranges splits into one piece per range.
        let clipped = clip_styles_to_ranges(vec![(0..30, style)], &[5..10, 20..25]);
        assert_eq!(
            clipped
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![5..10, 20..25]
        );

        assert!(clip_styles_to_ranges(styles, &[]).is_empty());
    }

    #[test]
    fn test_split_runs_by_bg_segments() {
        let run = TextRun {
            len: 0,
            font: gpui::font(".SystemUIFont"),
            color: gpui::blue(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let runs = vec![
            TextRun {
                len: 5,
                ..run.clone()
            },
            TextRun {
                len: 7,
                ..run.clone()
            },
            TextRun { len: 24, ..run },
        ];

        let bg_segments = vec![(8..12, gpui::red()), (12..18, gpui::blue())];
        let result = split_runs_by_bg_segments(5, &runs, &bg_segments);
        assert_eq!(
            result.iter().map(|run| run.len).collect::<Vec<_>>(),
            vec![3, 2, 2, 5, 1, 23]
        );
        assert_eq!(result[0].color, gpui::blue());
        assert_eq!(result[1].color, gpui::black());
        assert_eq!(result[2].color, gpui::black());
        assert_eq!(result[3].color, gpui::black());
        assert_eq!(result[4].color, gpui::black());
        assert_eq!(result[5].color, gpui::blue());
    }

    #[test]
    fn test_empty_bottom_height_outside_code_editor() {
        // Single-line / plain-text / auto-grow modes never reserve empty
        // bottom space, regardless of any override.
        for override_rows in [None, Some(0), Some(3), Some(99)] {
            assert_eq!(
                empty_bottom_height(false, override_rows, px(800.), px(20.)),
                px(0.),
            );
        }
    }

    #[test]
    fn test_empty_bottom_height_code_editor_default() {
        // `None`: roughly half the viewport, floored at
        // `BOTTOM_MARGIN_ROWS * line_height` so the empty area never
        // collapses to "less than a few lines" on tiny viewports.
        let line_height = px(20.);

        // Viewport much taller than the floor → half-viewport wins.
        assert_eq!(
            empty_bottom_height(true, None, px(800.), line_height),
            px(400.),
        );

        // Viewport shorter than 2 × floor → floor wins.
        let floor = BOTTOM_MARGIN_ROWS * line_height;
        assert_eq!(empty_bottom_height(true, None, px(40.), line_height), floor);
    }

    #[test]
    fn test_empty_bottom_height_explicit_row_count() {
        // `Some(n)`: exactly `n` line-heights. Caller fully controls
        // the trailing empty space; viewport size doesn't amplify it.
        let line_height = px(20.);

        for rows in [0_usize, 1, 3, 8, 64] {
            let expected = rows as f32 * line_height;
            assert_eq!(
                empty_bottom_height(true, Some(rows), px(800.), line_height),
                expected,
            );
            // Tiny viewport: still exactly `n × line_height`, no floor
            // applied when caller supplied an explicit count.
            assert_eq!(
                empty_bottom_height(true, Some(rows), px(20.), line_height),
                expected,
            );
        }
    }

    #[test]
    fn row_reveal_contains_the_whole_row_and_has_a_stable_offset() {
        let line_height = px(20.);
        let row_top = px(1000.);
        for viewport_height in [px(20.), px(30.), px(600.)] {
            for auto_grow in [false, true] {
                for surrounding in [None, Some(0), Some(50)] {
                    let padding = cursor_surrounding_padding(
                        auto_grow,
                        surrounding,
                        viewport_visible_lines(viewport_height, line_height),
                        line_height,
                    );
                    for previous in [px(-1500.), px(-1000.), px(0.)] {
                        let offset =
                            reveal_row(previous, row_top, line_height, viewport_height, padding);
                        assert!(row_top + offset >= px(0.));
                        assert!(row_top + offset + line_height <= viewport_height);
                        assert_eq!(
                            reveal_row(offset, row_top, line_height, viewport_height, padding),
                            offset,
                            "unchanged caret must not oscillate",
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn undersized_row_reveal_aligns_the_start_without_oscillating() {
        let offset = reveal_row(px(0.), px(80.), px(20.), px(10.), px(60.));
        assert_eq!(px(80.) + offset, px(0.));
        assert_eq!(
            reveal_row(offset, px(80.), px(20.), px(10.), px(60.)),
            offset
        );
    }

    #[test]
    fn large_line_count_coordinates_stay_aligned_past_f32_cliff() {
        for line_height in [px(22.5), px(23.0)] {
            let line_height_f64 = f64::from(f32::from(line_height));
            let viewport_height_f64 = 700.0_f64;
            for target_row in [
                729_461_usize,
                5_835_553,
                5_835_554,
                8_034_423,
                9_101_078,
                25_000_000,
            ] {
                let total_rows = target_row + 500;
                let scroll_height_f64 = total_rows as f64 * line_height_f64;
                let row_top_f64 = target_row as f64 * line_height_f64;
                let scroll_y_f64 = clamp_vertical_scroll_offset_f64(
                    reveal_row_f64(0.0, row_top_f64, line_height_f64, viewport_height_f64, 90.0),
                    scroll_height_f64,
                    viewport_height_f64,
                );
                let first_display = ((-scroll_y_f64).max(0.0) / line_height_f64).floor() as usize;
                let visible_top =
                    px((first_display as f64 * line_height_f64 + scroll_y_f64) as f32);
                assert!(
                    visible_top.abs() <= line_height,
                    "visible_top out of viewport range at row {target_row}: {visible_top:?}"
                );
                let layout = LastLayout {
                    visible_range: first_display..first_display + 40,
                    visible_buffer_lines: Vec::new(),
                    visible_line_byte_offsets: Vec::new(),
                    visible_top,
                    anchor_display_row: first_display,
                    visible_range_offset: 0..0,
                    lines: Rc::new(Vec::new()),
                    line_height,
                    wrap_width: None,
                    wrapping_indent: crate::input::WrappingIndent::None,
                    line_number_width: px(60.),
                    gutter_gap: LINE_NUMBER_RIGHT_MARGIN,
                    gutter_icon_width: px(0.),
                    gutter_decorations_width: px(0.),
                    ghost_lines: None,
                    spacer_rows: Vec::new(),
                    gutter_side: crate::Side::Left,
                    gutter_order: crate::input::GutterColumn::DEFAULT_ORDER,
                    text_origin_x: px(60.),
                    gutter_origin_x: px(0.),
                    text_width: px(800.),
                    space_width: px(8.),
                    cursor_bounds: None,
                    text_align: gpui::TextAlign::Left,
                    content_width: px(800.),
                    masked: false,
                };
                for k in 0..30_usize {
                    let row = first_display + k;
                    let step = f32::from(layout.local_row_y((k + 1) as isize))
                        - f32::from(layout.local_row_y(k as isize));
                    assert!(
                        (step - f32::from(line_height)).abs() < 0.001,
                        "row spacing drift at row {row}: {step} vs {line_height:?}"
                    );
                    assert_eq!(
                        layout.display_row_y(row),
                        layout.local_row_y(k as isize),
                        "caret and row highlight must match bit-for-bit at row {row}"
                    );
                }
                let micro_scroll = clamp_vertical_scroll_offset_f64(
                    scroll_y_f64 - 4.0,
                    scroll_height_f64,
                    viewport_height_f64,
                );
                assert!(
                    (micro_scroll - (scroll_y_f64 - 4.0)).abs() < 1e-6,
                    "f64 scroll must retain 4px step at row {target_row}"
                );
            }
        }
    }

    /// The middle of the `column`'s band in the gutter, in window coordinates.
    fn gutter_column_middle(state: &EditorState, column: GutterColumn) -> Option<Pixels> {
        let layout = state.last_layout.as_ref().unwrap();
        let (x, width) = gutter_column(layout, state.mode.is_folding(), column);
        (width > px(0.)).then(|| state.input_bounds.origin.x + x + width.half())
    }

    fn hit_column(hit: InputHit) -> Option<GutterColumn> {
        match hit.area {
            InputHitArea::Gutter { column, .. } => column,
            _ => None,
        }
    }

    fn hit_offset(hit: InputHit) -> Option<usize> {
        match hit.area {
            InputHitArea::Text { offset, .. } => Some(offset),
            _ => None,
        }
    }

    #[gpui::test]
    fn hit_test_tells_the_gutter_from_the_text(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "one\ntwo\nthree", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let unpainted = cx.new(|cx| EditorState::new(window, cx).default_value("a"));
            assert!(unpainted.read(cx).hit_test(point(px(1.), px(1.))).is_none());
            editor.update(cx, |state, cx| {
                state.create_line_decorations_collection(Bands::new(true), cx);
            });

            for side in [Side::Left, Side::Right] {
                editor.update(cx, |state, cx| state.set_gutter_side(side, cx));
                window.draw(cx).clear(cx);
                let state = editor.read(cx);
                let gutter = state.last_gutter_bounds.unwrap();
                let row = state.row_bounds(1).unwrap();
                let y = row.center().y;

                let mut columns = 0;
                for column in [
                    GutterColumn::FoldIcons,
                    GutterColumn::LineNumbers,
                    GutterColumn::Icons,
                ] {
                    let Some(x) = gutter_column_middle(state, column) else {
                        continue;
                    };
                    columns += 1;
                    let hit = state.hit_test(point(x, y)).unwrap();
                    assert_eq!(hit_column(hit), Some(column), "{side:?}");
                    assert_eq!(hit.row, Some(1));
                    assert!(!hit.spacer);
                }
                assert!(columns >= 2, "line numbers and icons");
                assert!(gutter_column_middle(state, GutterColumn::Icons).is_some());

                let margin = if side.is_left() {
                    gutter.right() - px(1.)
                } else {
                    gutter.left() + px(1.)
                };
                let hit = state.hit_test(point(margin, y)).unwrap();
                assert_eq!(hit.area, InputHitArea::Gutter { column: None });
                assert_eq!(hit.row, Some(1));

                let below = state.row_bounds(2).unwrap().bottom() + state.line_height().unwrap();
                let x = gutter_column_middle(state, GutterColumn::LineNumbers).unwrap();
                let hit = state.hit_test(point(x, below)).unwrap();
                assert!(matches!(hit.area, InputHitArea::Gutter { .. }));
                assert_eq!(hit.row, None);

                let x = if side.is_left() {
                    gutter.right() + px(30.)
                } else {
                    gutter.left() - px(30.)
                };
                let hit = state.hit_test(point(x, y)).unwrap();
                assert_eq!(hit.row, Some(1));
                assert_eq!(
                    hit_offset(hit),
                    Some(state.index_for_mouse_position(point(x, y)).0)
                );
                assert!((4..=7).contains(&hit_offset(hit).unwrap()), "{hit:?}");

                let outside = point(state.input_bounds.right() + px(500.), y);
                assert!(state.hit_test(outside).is_none());
            }
        });
    }

    #[gpui::test]
    fn hit_test_puts_a_spacer_row_beside_its_line(cx: &mut TestAppContext) {
        use crate::input::Spacer;
        let (editor, window, _) =
            spaced_editor(cx, false, vec![Spacer::above(1, 1), Spacer::below(1, 2)]);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let line_height = state.line_height().unwrap();
            let row = state.row_bounds(1).unwrap();
            let gutter_x = gutter_column_middle(state, GutterColumn::LineNumbers).unwrap();
            let text_x = state.last_gutter_bounds.unwrap().right() + px(10.);
            for (y, spacer) in [
                (row.top() - line_height.half(), true),
                (row.center().y, false),
                (row.bottom() + line_height.half(), true),
                (row.bottom() + line_height * 1.5, true),
            ] {
                for x in [gutter_x, text_x] {
                    let hit = state.hit_test(point(x, y)).unwrap();
                    assert_eq!(hit.row, Some(1), "{y:?} {hit:?}");
                    assert_eq!(hit.spacer, spacer, "{y:?} {hit:?}");
                }
            }
            let probe = point(gutter_x, state.row_bounds(2).unwrap().top() + px(1.));
            let next = state.hit_test(probe).unwrap();
            assert_eq!((next.row, next.spacer), (Some(2), false));

            editor.update(cx, |state, cx| {
                state.set_cursor_position(lsp_types::Position::new(1, 3), window, cx);
                state.extras.inline_completion.item = Some(lsp_types::InlineCompletionItem {
                    insert_text: "\nghost".into(),
                    filter_text: None,
                    range: None,
                    command: None,
                    insert_text_format: None,
                });
                cx.notify();
            });
            window.draw(cx).clear(cx);
            let state = editor.read(cx);
            let row = state.row_bounds(1).unwrap();
            let ghost = state.hit_test(point(gutter_x, row.bottom() + line_height.half()));
            assert_eq!(ghost.unwrap().row, None);
            let ghost = state.hit_test(point(text_x, row.bottom() + line_height.half()));
            assert_eq!(
                ghost.map(|hit| (hit.row, hit.spacer)),
                Some((Some(1), false))
            );
            for y in [
                row.bottom() + line_height * 1.5,
                row.bottom() + line_height * 2.5,
            ] {
                for x in [gutter_x, text_x] {
                    let hit = state.hit_test(point(x, y)).unwrap();
                    assert_eq!((hit.row, hit.spacer), (Some(1), true), "{y:?}");
                }
            }
            for x in [gutter_x, text_x] {
                let probe = point(x, state.row_bounds(2).unwrap().top() + px(1.));
                let next = state.hit_test(probe).unwrap();
                assert_eq!((next.row, next.spacer), (Some(2), false));
            }
        });
    }
    #[gpui::test]
    fn a_right_click_on_the_gutter_tells_the_menu_its_row(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "one\ntwo\nthree", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let opened: Rc<std::cell::RefCell<Vec<Option<InputHit>>>> = Default::default();
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                let input = cx.weak_entity();
                let opened = opened.clone();
                state.on_context_menu(Rc::new(move |_, _, _, _, cx| {
                    let hit = input
                        .upgrade()
                        .and_then(|input| input.read(cx).context_menu_hit());
                    opened.borrow_mut().push(hit);
                }));
            });
            window.draw(cx).clear(cx);
        });
        let (gutter, text, rows) = cx.update(|_, cx| {
            let state = editor.read(cx);
            let gutter = gutter_column_middle(state, GutterColumn::LineNumbers).unwrap();
            let text = state.last_gutter_bounds.unwrap().right() + px(10.);
            let rows: Vec<Pixels> = (0..3)
                .map(|row| state.row_bounds(row).unwrap().center().y)
                .collect();
            (gutter, text, rows)
        });
        let right_click = |cx: &mut VisualTestContext, position: Point<Pixels>| {
            cx.simulate_mouse_down(position, MouseButton::Right, Default::default());
            cx.simulate_mouse_up(position, MouseButton::Right, Default::default());
            cx.run_until_parked();
            let hit = opened.borrow_mut().pop().expect("the menu opened");
            let selected = cx.update(|_, cx| editor.read(cx).selected_range());
            (hit.unwrap(), selected)
        };

        let (hit, selected) = right_click(&mut cx, point(gutter, rows[1]));
        assert_eq!(hit_column(hit), Some(GutterColumn::LineNumbers));
        assert_eq!(hit.row, Some(1));
        assert_eq!(selected, 4..4);

        let (hit, selected) = right_click(&mut cx, point(text, rows[2]));
        assert_eq!(hit.row, Some(2));
        let offset = hit_offset(hit).unwrap();
        assert!(offset >= 8, "{hit:?}");
        assert_eq!(selected, offset..offset);
        cx.update(|_, cx| assert_eq!(editor.read(cx).context_menu_offset(), Some(offset)));
    }

    mod wheel_input_boundaries {
        use crate::{
            ScrollBounce,
            input::{InlineToken, InlineTokenPresentation, TextareaState},
        };
        use gpui::{
            AppContext as _, Bounds, Context, Edges, Entity, InteractiveElement as _, IntoElement,
            ParentElement as _, Pixels, PlatformInput, Point, Render, ScrollDelta, ScrollEvent,
            ScrollHandle, StatefulInteractiveElement as _, Styled as _, TestAppContext, TouchPhase,
            VisualTestContext, Window, div, point, px, size,
        };
        use std::{cell::Cell, rc::Rc, time::Duration};

        struct PaddedInput(Entity<TextareaState>, Option<ScrollHandle>);

        impl Render for PaddedInput {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                if let Some(outer) = &self.1 {
                    ScrollBounce::new(
                        "input-page-bounce",
                        outer,
                        div()
                            .id("input-page-viewport")
                            .w(px(240.))
                            .h(px(300.))
                            .overflow_y_scroll()
                            .track_scroll(outer)
                            .child(div().h(px(100.)))
                            .child(div().h(px(160.)).child(self.0.clone()))
                            .child(div().h(px(600.))),
                    )
                    .enabled(true)
                    .into_any_element()
                } else {
                    div().size_full().child(self.0.clone()).into_any_element()
                }
            }
        }

        fn paint(cx: &mut VisualTestContext) {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }

        fn settle(cx: &mut VisualTestContext) {
            for _ in 0..120 {
                cx.executor().advance_clock(Duration::from_millis(16));
                paint(cx);
            }
        }

        fn fixture(
            cx: &mut TestAppContext,
            bounce: bool,
            stopped: Option<Rc<Cell<usize>>>,
        ) -> (Entity<TextareaState>, VisualTestContext) {
            fixture_in_page(cx, bounce, stopped, None)
        }

        fn fixture_in_page(
            cx: &mut TestAppContext,
            bounce: bool,
            stopped: Option<Rc<Cell<usize>>>,
            outer: Option<ScrollHandle>,
        ) -> (Entity<TextareaState>, VisualTestContext) {
            cx.update(crate::init);
            let wide = "a long unwrapped row ".repeat(32);
            let text = format!("@a {wide}\n{}", format!("{wide}\n").repeat(39));
            let mut input = None;
            let height = if outer.is_some() { 400. } else { 160. };
            let window = cx.open_window(size(px(240.), px(height)), |window, cx| {
                let state = cx.new(|cx| {
                    let mut state = TextareaState::new(window, cx)
                        .soft_wrap(false)
                        .scroll_bounce(bounce)
                        .default_value(text);
                    state.set_editor_paddings(Edges {
                        top: px(16.),
                        right: px(16.),
                        bottom: px(16.),
                        left: px(16.),
                    });
                    state
                });
                if let Some(stopped) = stopped {
                    state.update(cx, |state, cx| {
                        state
                            .replace_range_with_token(
                                0..2,
                                InlineToken::new("wheel-blocker", "@a"),
                                window,
                                cx,
                            )
                            .unwrap();
                        state.set_token_presentation(InlineTokenPresentation::default().token(
                            move |_, _, _| {
                                let stopped = stopped.clone();
                                div().id("wheel-blocker").w(px(60.)).h(px(16.)).on_scroll(
                                    move |_, _, cx| {
                                        stopped.set(stopped.get() + 1);
                                        cx.stop_propagation();
                                    },
                                )
                            },
                        ));
                    });
                }
                input = Some(state.clone());
                PaddedInput(state, outer)
            });
            let input = input.unwrap();
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            paint(&mut cx);
            input.read_with(&cx, |state, _| {
                assert!(
                    state.content_height_f64()
                        > f64::from(state.input_bounds().size.height.as_f32()) + 100.,
                    "the fixture must have vertical room"
                );
                assert_eq!(state.scroll_offset(), Point::default());
                assert_eq!(
                    state.text_bounds().unwrap().origin.y - state.input_bounds().origin.y,
                    px(0.)
                );
            });
            (input, cx)
        }

        fn positions(
            input: &Entity<TextareaState>,
            cx: &VisualTestContext,
        ) -> (Point<Pixels>, Point<Pixels>) {
            input.read_with(cx, |state, _| {
                let viewport = state.input_bounds();
                let text = viewport.center();
                let padding = point(px(8.), text.y);
                let frame = Bounds::new(Point::default(), size(px(240.), px(160.)));
                assert!(viewport.contains(&text));
                assert!(frame.contains(&padding));
                assert!(
                    !viewport.contains(&padding),
                    "the fallback probe must miss TextElement's hitbox"
                );
                (text, padding)
            })
        }

        fn packets(
            cx: &mut VisualTestContext,
            packets: &[(Point<Pixels>, Point<Pixels>, TouchPhase)],
        ) {
            cx.update(|window, cx| {
                for &(position, delta, touch_phase) in packets {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position,
                            delta: ScrollDelta::Pixels(delta),
                            touch_phase,
                            ..Default::default()
                        }),
                        cx,
                    );
                }
            });
        }

        fn offset(input: &Entity<TextareaState>, cx: &VisualTestContext) -> Point<Pixels> {
            input.read_with(cx, |state, _| state.scroll_offset())
        }

        fn stretch(input: &Entity<TextareaState>, cx: &VisualTestContext) -> Pixels {
            input.read_with(cx, |state, _| {
                state.text_bounds().unwrap().origin.y - state.input_bounds().origin.y
            })
        }

        #[gpui::test]
        fn a_horizontal_delta_moves_text_once_during_an_acquired_vertical_gesture(
            cx: &mut TestAppContext,
        ) {
            for (name, phase, dy, on_padding) in [
                ("ended on text", TouchPhase::Ended, 0., false),
                ("ended on padding", TouchPhase::Ended, 0., true),
                ("cancelled on text", TouchPhase::Cancelled, 0., false),
                ("cancelled on padding", TouchPhase::Cancelled, 0., true),
                (
                    "vertical edge absorbs a diagonal move",
                    TouchPhase::Moved,
                    -40.,
                    false,
                ),
            ] {
                eprintln!("case: {name}");
                let mut app = cx.new_app();
                let (input, mut cx) = fixture(&mut app, true, None);
                let bottom = input.read_with(&cx, |state, _| {
                    -(state.content_height_f64()
                        - f64::from(state.input_bounds().size.height.as_f32()))
                });
                input.update(&mut cx, |state, cx| {
                    state.set_scroll_offset(point(px(-100.), px(bottom as f32)), cx);
                });
                paint(&mut cx);
                assert_eq!(offset(&input, &cx).x, px(-100.), "horizontal room exists");
                input.update(&mut cx, |state, cx| {
                    state.set_scroll_offset(point(px(0.), px(bottom as f32)), cx);
                });
                paint(&mut cx);
                let at_end = offset(&input, &cx);
                assert_eq!(at_end, point(px(0.), px(bottom as f32)));
                let (text, padding) = positions(&input, &cx);
                packets(
                    &mut cx,
                    &[(text, point(px(0.), px(-30.)), TouchPhase::Started)],
                );
                paint(&mut cx);
                assert_eq!(offset(&input, &cx), at_end);
                assert!(stretch(&input, &cx) < px(0.), "vertical drag was acquired");
                let at = if on_padding { padding } else { text };
                packets(&mut cx, &[(at, point(px(-30.), px(dy)), phase)]);
                paint(&mut cx);
                assert_eq!(offset(&input, &cx), point(px(-30.), at_end.y));
                if phase == TouchPhase::Moved {
                    // The y-dominant packet was absorbed entirely by the elastic
                    // edge; its independent x movement still happened once.
                    assert!(stretch(&input, &cx) < px(0.));
                    packets(&mut cx, &[(text, Point::default(), TouchPhase::Ended)]);
                    paint(&mut cx);
                }
                settle(&mut cx);
                assert_eq!(offset(&input, &cx), point(px(-30.), at_end.y));
                assert_eq!(stretch(&input, &cx), px(0.));
            }
        }

        #[gpui::test]
        fn the_input_frame_scrolls_outside_the_text_hitbox(cx: &mut TestAppContext) {
            let (input, mut cx) = fixture(cx, true, None);
            let (_, padding) = positions(&input, &cx);
            packets(
                &mut cx,
                &[
                    (padding, point(px(0.), px(-30.)), TouchPhase::Started),
                    (padding, Point::default(), TouchPhase::Ended),
                ],
            );
            paint(&mut cx);
            assert_eq!(offset(&input, &cx), point(px(0.), px(-30.)));
            assert_eq!(stretch(&input, &cx), px(0.));
        }

        #[gpui::test]
        fn an_unmoved_touch_can_end_on_the_input_padding(cx: &mut TestAppContext) {
            for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                for start_on_padding in [false, true] {
                    for paint_between in [false, true] {
                        eprintln!(
                            "terminal={terminal:?}, start_on_padding={start_on_padding}, paint_between={paint_between}"
                        );
                        let mut app = cx.new_app();
                        let (input, mut cx) = fixture(&mut app, true, None);
                        let (text, padding) = positions(&input, &cx);
                        let start = if start_on_padding { padding } else { text };
                        let first = (start, Point::default(), TouchPhase::Started);
                        let last = (padding, point(px(0.), px(30.)), terminal);
                        if paint_between {
                            packets(&mut cx, &[first]);
                            paint(&mut cx);
                            packets(&mut cx, &[last]);
                        } else {
                            packets(&mut cx, &[first, last]);
                        }
                        paint(&mut cx);
                        assert_eq!(offset(&input, &cx), Point::default());
                        assert!(
                            stretch(&input, &cx) > px(0.),
                            "the last displacement belongs to the pending touch"
                        );
                        settle(&mut cx);
                        assert_eq!(offset(&input, &cx), Point::default());
                        assert_eq!(stretch(&input, &cx), px(0.), "the same packet released it");
                    }
                }
            }
        }

        #[gpui::test]
        fn a_token_stopping_bubble_does_not_suppress_the_next_padding_packet(
            cx: &mut TestAppContext,
        ) {
            for paint_between in [false, true] {
                eprintln!("paint_between={paint_between}");
                let mut app = cx.new_app();
                let stopped = Rc::new(Cell::new(0));
                let (input, mut cx) = fixture(&mut app, false, Some(stopped.clone()));
                let (_, padding) = positions(&input, &cx);
                let token = input.read_with(&cx, |state, _| {
                    let token = state.range_to_bounds(&(0..2)).unwrap().center();
                    assert!(state.input_bounds().contains(&token));
                    token
                });
                // At the upper edge a non-bouncing input declines this outward
                // packet in Capture; its token then stops Bubble before the
                // enclosing Input can consume that dispatch's cached decision.
                packets(
                    &mut cx,
                    &[(token, point(px(0.), px(30.)), TouchPhase::Started)],
                );
                assert_eq!(stopped.get(), 1, "the real token child stopped Bubble");
                assert_eq!(offset(&input, &cx), Point::default());
                if paint_between {
                    paint(&mut cx);
                }
                // The padding is part of the Input frame but misses TextElement.
                // Its inward delta must make a fresh decision for this dispatch.
                packets(
                    &mut cx,
                    &[(padding, point(px(0.), px(-30.)), TouchPhase::Moved)],
                );
                paint(&mut cx);
                assert_eq!(stopped.get(), 1, "the padding packet did not hit the token");
                assert_eq!(offset(&input, &cx), point(px(0.), px(-30.)));
                assert_eq!(stretch(&input, &cx), px(0.));
            }
        }

        #[gpui::test]
        fn a_new_page_gesture_releases_the_previous_input_edge(cx: &mut TestAppContext) {
            let outer = ScrollHandle::new();
            let (input, mut cx) = fixture_in_page(cx, true, None, Some(outer.clone()));
            let bottom = input.read_with(&cx, |state, _| {
                -(state.content_height_f64() - f64::from(state.input_bounds().size.height.as_f32()))
            });
            input.update(&mut cx, |state, cx| {
                state.set_scroll_offset(point(px(0.), px(bottom as f32 + 20.)), cx);
            });
            paint(&mut cx);
            let text = input.read_with(&cx, |state, _| state.input_bounds().center());
            let page = point(px(120.), px(20.));
            assert!(!input.read_with(&cx, |state, _| state.input_bounds().contains(&page)));
            let origin = outer.bounds().origin.y;
            packets(
                &mut cx,
                &[(text, point(px(0.), px(-30.)), TouchPhase::Started)],
            );
            paint(&mut cx);
            assert!(stretch(&input, &cx) < px(0.));
            packets(
                &mut cx,
                &[(page, point(px(0.), px(30.)), TouchPhase::Started)],
            );
            paint(&mut cx);
            assert!(outer.bounds().origin.y > origin);
            packets(&mut cx, &[(page, Point::default(), TouchPhase::Ended)]);
            settle(&mut cx);
            assert_eq!(outer.bounds().origin.y, origin);
            assert_eq!(outer.offset(), Point::default());
            assert_eq!(offset(&input, &cx), point(px(0.), px(bottom as f32)));
            assert_eq!(stretch(&input, &cx), px(0.));
        }

        #[gpui::test]
        fn a_token_stopping_bubble_does_not_leave_a_claim_against_its_parent(
            cx: &mut TestAppContext,
        ) {
            let outer = ScrollHandle::new();
            let stopped = Rc::new(Cell::new(0));
            let (input, mut cx) =
                fixture_in_page(cx, true, Some(stopped.clone()), Some(outer.clone()));
            assert!(outer.max_offset().y > px(0.));
            let outer_origin = outer.bounds().origin.y;
            let (token, text, relative_origin) = input.read_with(&cx, |state, _| {
                let viewport = state.input_bounds();
                let token = state.range_to_bounds(&(0..2)).unwrap();
                let text = viewport.center();
                assert!(viewport.contains(&token.center()));
                assert!(viewport.contains(&text));
                assert!(!token.contains(&text), "the new start must miss the token");
                (token.center(), text, viewport.origin.y - outer_origin)
            });
            cx.update(|window, cx| {
                for (index, (position, dy)) in [(token, -30.), (text, 30.)].into_iter().enumerate()
                {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position,
                            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                            touch_phase: TouchPhase::Started,
                            ..Default::default()
                        }),
                        cx,
                    );
                    if index == 0 {
                        assert_eq!(stopped.get(), 1, "the claimed packet reached the token");
                        assert_eq!(input.read(cx).scroll_offset(), Point::default());
                        assert_eq!(outer.offset(), Point::default());
                    }
                }
            });
            paint(&mut cx);
            assert_eq!(stopped.get(), 1);
            assert_eq!(offset(&input, &cx), Point::default());
            assert_eq!(outer.offset(), Point::default());
            assert!(
                outer.bounds().origin.y > outer_origin,
                "the new outward gesture belongs to the parent"
            );
            input.read_with(&cx, |state, _| {
                assert_eq!(
                    state.input_bounds().origin.y - outer.bounds().origin.y,
                    relative_origin,
                    "the Input follows the parent's stretch"
                );
            });
            assert_eq!(
                stretch(&input, &cx),
                px(0.),
                "the Input did not stretch separately"
            );
            packets(&mut cx, &[(text, Point::default(), TouchPhase::Ended)]);
            settle(&mut cx);
            assert_eq!(outer.bounds().origin.y, outer_origin);
            assert_eq!(outer.offset(), Point::default());
            assert_eq!(offset(&input, &cx), Point::default());
            assert_eq!(stretch(&input, &cx), px(0.));
        }

        #[gpui::test]
        fn a_token_can_stop_a_terminal_delta_without_holding_the_input_drag(
            cx: &mut TestAppContext,
        ) {
            for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                for terminal_dy in [0., 5.] {
                    eprintln!("terminal={terminal:?}, terminal_dy={terminal_dy}");
                    let mut app = cx.new_app();
                    let outer = ScrollHandle::new();
                    let stopped = Rc::new(Cell::new(0));
                    let (input, mut cx) =
                        fixture_in_page(&mut app, true, Some(stopped.clone()), Some(outer.clone()));
                    assert!(outer.max_offset().y > px(40.));
                    outer.set_offset(point(px(0.), px(-40.)));
                    paint(&mut cx);
                    assert_eq!(outer.offset(), point(px(0.), px(-40.)));
                    let outer_origin = outer.bounds().origin.y;
                    let pointer = input.read_with(&cx, |state, _| {
                        let token = state.range_to_bounds(&(0..2)).unwrap();
                        let pointer = token.center();
                        assert!(state.input_bounds().contains(&pointer));
                        assert!(outer.bounds().contains(&pointer));
                        pointer
                    });

                    input.update(&mut cx, |state, cx| {
                        state.set_scroll_offset(point(px(0.), px(-20.)), cx);
                    });
                    paint(&mut cx);
                    assert_eq!(offset(&input, &cx), point(px(0.), px(-20.)));
                    assert_eq!(stretch(&input, &cx), px(0.));
                    input.read_with(&cx, |state, _| {
                        assert!(state.input_bounds().contains(&pointer));
                        assert!(
                            !state.range_to_bounds(&(0..2)).unwrap().contains(&pointer),
                            "the acquisition packet must miss the scrolled token"
                        );
                    });
                    packets(
                        &mut cx,
                        &[(pointer, point(px(0.), px(20.)), TouchPhase::Started)],
                    );
                    paint(&mut cx);
                    assert_eq!(stopped.get(), 0, "ordinary text acquired the movement");
                    assert_eq!(offset(&input, &cx), Point::default());
                    assert_eq!(
                        stretch(&input, &cx),
                        px(0.),
                        "the drag reached the exact edge"
                    );
                    assert_eq!(outer.offset(), point(px(0.), px(-40.)));
                    let (text, input_origin) = input.read_with(&cx, |state, _| {
                        let viewport = state.input_bounds();
                        let token = state.range_to_bounds(&(0..2)).unwrap();
                        assert!(
                            token.contains(&pointer),
                            "the token moved beneath the fixed pointer"
                        );
                        assert!(viewport.contains(&pointer));
                        let text = viewport.center();
                        assert!(
                            !token.contains(&text),
                            "the later wheel must miss the token"
                        );
                        (text, viewport.origin.y)
                    });

                    packets(
                        &mut cx,
                        &[(pointer, point(px(0.), px(terminal_dy)), terminal)],
                    );
                    assert_eq!(stopped.get(), 1, "the token consumed the terminal packet");
                    paint(&mut cx);
                    assert_eq!(offset(&input, &cx), Point::default());
                    assert_eq!(outer.offset(), point(px(0.), px(-40.)));
                    assert_eq!(
                        stretch(&input, &cx),
                        px(0.),
                        "a child-consumed terminal delta must not also stretch the Input"
                    );
                    cx.executor().advance_clock(Duration::from_millis(300));
                    paint(&mut cx);
                    assert_eq!(outer.bounds().origin.y, outer_origin);
                    assert_eq!(
                        input.read_with(&cx, |state, _| state.input_bounds().origin.y),
                        input_origin
                    );

                    packets(
                        &mut cx,
                        &[(text, point(px(0.), px(10.)), TouchPhase::Moved)],
                    );
                    paint(&mut cx);
                    assert_eq!(stopped.get(), 1, "the fresh wheel did not hit the token");
                    assert_eq!(
                        outer.offset(),
                        point(px(0.), px(-30.)),
                        "the released Input must yield a fresh outward wheel to its parent"
                    );
                    assert_eq!(offset(&input, &cx), Point::default());
                    assert_eq!(stretch(&input, &cx), px(0.));
                    assert_eq!(outer.bounds().origin.y, outer_origin);
                    assert_eq!(
                        input.read_with(&cx, |state, _| state.input_bounds().origin.y),
                        input_origin + px(10.),
                        "the Input follows only its parent's logical scrolling"
                    );
                }
            }
        }

        #[gpui::test]
        fn a_token_consuming_a_terminal_releases_the_visible_input_edge_without_more_input(
            cx: &mut TestAppContext,
        ) {
            for terminal in [TouchPhase::Ended, TouchPhase::Cancelled] {
                for terminal_dy in [0., 5.] {
                    eprintln!("terminal={terminal:?}, terminal_dy={terminal_dy}");
                    let mut app = cx.new_app();
                    let outer = ScrollHandle::new();
                    let stopped = Rc::new(Cell::new(0));
                    let (input, mut cx) =
                        fixture_in_page(&mut app, true, Some(stopped.clone()), Some(outer.clone()));
                    assert!(outer.max_offset().y > px(40.));
                    outer.set_offset(point(px(0.), px(-40.)));
                    paint(&mut cx);
                    assert_eq!(outer.offset(), point(px(0.), px(-40.)));
                    let outer_origin = outer.bounds().origin.y;
                    let (pointer, input_origin) = input.read_with(&cx, |state, _| {
                        let pointer = state.range_to_bounds(&(0..2)).unwrap().center();
                        assert!(state.input_bounds().contains(&pointer));
                        assert!(outer.bounds().contains(&pointer));
                        (pointer, state.input_bounds().origin.y)
                    });
                    input.update(&mut cx, |state, cx| {
                        state.set_scroll_offset(point(px(0.), px(-20.)), cx);
                    });
                    paint(&mut cx);
                    assert_eq!(offset(&input, &cx), point(px(0.), px(-20.)));
                    input.read_with(&cx, |state, _| {
                        assert!(state.input_bounds().contains(&pointer));
                        assert!(
                            !state.range_to_bounds(&(0..2)).unwrap().contains(&pointer),
                            "the acquisition packet must miss the scrolled token"
                        );
                    });
                    packets(
                        &mut cx,
                        &[(pointer, point(px(0.), px(30.)), TouchPhase::Started)],
                    );
                    paint(&mut cx);
                    assert_eq!(stopped.get(), 0, "ordinary text acquired the movement");
                    assert_eq!(offset(&input, &cx), Point::default());
                    assert_eq!(outer.offset(), point(px(0.), px(-40.)));
                    let held = stretch(&input, &cx);
                    assert!(
                        held > px(0.),
                        "the remaining 10 px visibly stretched the Input"
                    );
                    input.read_with(&cx, |state, _| {
                        assert!(state.input_bounds().contains(&pointer));
                        assert!(
                            state.range_to_bounds(&(0..2)).unwrap().contains(&pointer),
                            "the token moved beneath the fixed pointer"
                        );
                    });
                    packets(
                        &mut cx,
                        &[(pointer, point(px(0.), px(terminal_dy)), terminal)],
                    );
                    assert_eq!(stopped.get(), 1, "the token consumed the terminal packet");
                    paint(&mut cx);
                    assert_eq!(offset(&input, &cx), Point::default());
                    assert_eq!(outer.offset(), point(px(0.), px(-40.)));
                    assert!(
                        (stretch(&input, &cx) - held).abs() < px(0.01),
                        "the child-consumed terminal delta must not also pull the Input edge"
                    );

                    // No further input events: only the spring's prepaint path can finish.
                    settle(&mut cx);
                    assert_eq!(stopped.get(), 1);
                    assert_eq!(offset(&input, &cx), Point::default());
                    assert_eq!(outer.offset(), point(px(0.), px(-40.)));
                    assert_eq!(outer.bounds().origin.y, outer_origin);
                    assert_eq!(
                        input.read_with(&cx, |state, _| state.input_bounds().origin.y),
                        input_origin
                    );
                    assert_eq!(
                        stretch(&input, &cx),
                        px(0.),
                        "the intercepted terminal must release the visible edge without another event"
                    );
                }
            }
        }
    }

    #[gpui::test]
    fn a_presentational_editor_captures_no_accessibility_runs(cx: &mut TestAppContext) {
        let (editor, window) = decoration_editor(cx, "one\ntwo\n", false);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_accessibility_activation();
        // The last step also takes the runs of the role before it.
        for (role, has_runs) in [
            (None, false),
            (Some(gpui::Role::MultilineTextInput), true),
            (None, false),
        ] {
            cx.update(|window, cx| {
                editor.update(cx, |state, cx| {
                    state.set_accessibility(crate::input::InputAccessibility::new(role));
                    cx.notify();
                });
                window.draw(cx).clear(cx);
                assert_eq!(
                    editor.read(cx).a11y_text_cache.is_some(),
                    has_runs,
                    "{role:?}"
                );
            });
        }
    }

    /// Per-keystroke cost of a large editor while an accessibility client is
    /// active (#4791). Run with `--ignored --nocapture` to print the timings.
    #[gpui::test]
    #[ignore]
    fn typing_cost_with_an_accessibility_client(cx: &mut TestAppContext) {
        for lines in [50usize, 500, 2_500, 5_000] {
            let text: String = (0..lines)
                .map(|i| format!("{i:06} {}\n", "lorem ipsum dolor sit amet ".repeat(4)))
                .collect();
            for a11y in [false, true] {
                let (editor, window) = decoration_editor(cx, &text, false);
                let mut cx = VisualTestContext::from_window(window.into(), cx);
                if a11y {
                    cx.simulate_accessibility_activation();
                }
                cx.update(|window, cx| {
                    editor.update(cx, |state, _| {
                        state.set_accessibility(crate::input::InputAccessibility::new(Some(
                            gpui::Role::MultilineTextInput,
                        )))
                    });
                    window.draw(cx).clear(cx);
                    let start = std::time::Instant::now();
                    for _ in 0..20 {
                        editor.update(cx, |state, cx| state.insert("x", window, cx));
                        window.draw(cx).clear(cx);
                    }
                    eprintln!(
                        "#4791 bytes={} a11y={a11y} per_keystroke={:.2}ms",
                        text.len(),
                        start.elapsed().as_secs_f64() * 1000. / 20.
                    );
                });
            }
        }
    }
}
