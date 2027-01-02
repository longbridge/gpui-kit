use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::{Arc, Mutex},
};
use unicode_segmentation::UnicodeSegmentation as _;

use gpui::{
    AbsoluteLength, AnyElement, App, AvailableSpace, Bounds, DefiniteLength, Element, ElementId,
    GlobalElementId, Hsla, ImageSource, InspectorElementId, InteractiveElement as _, IntoElement,
    LayoutId, LineFragment as WrapLineFragment, ObjectFit, ParentElement as _, PathBuilder, Pixels,
    Refineable as _, ShapedLine, SharedString, Size, StyleRefinement, Styled, StyledImage as _,
    TextAlign, TextRun, TextStyle, WhiteSpace, Window, canvas, div, img, point,
    prelude::FluentBuilder as _, px, relative, size,
};

use super::node::VerticalAlign;
use super::state::{ParagraphRows, TextViewState};
use crate::text::text_view::{LinkClickHandlerFn, linked_image};

use super::{
    inline::{
        Inline, InlineHighlight, InlineState, aligned_row_left, code_insets, text_runs,
        text_size_ranges,
    },
    inline_object::{InlineObject, MeasuredInlineObject},
    node::LinkMark,
    range_highlight::{RangePaint, RevealAt},
    selection_adapter::OffscreenLayout,
};

const IMAGE_LEN: usize = 1;
pub(super) const INLINE_CODE_PADDING: f32 = 4.;

pub(super) struct InlineFlow {
    id: ElementId,
    items: Vec<InlineFlowItem>,
    link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    /// The block editor leaf this flow renders (design D3): its fragments
    /// and atoms are reported to the editor sink as pieces.
    editor_key: Option<u64>,
}

/// Bytes an image or custom inline node occupies in an editor leaf (one
/// U+FFFC).
const EDITOR_ATOM_LEN: usize = '\u{FFFC}'.len_utf8();

pub(super) type InlineRenderer = dyn Fn(&super::InlineRenderContext, &mut Window, &mut App) -> Option<super::InlineElement>
    + Send
    + Sync;

pub(super) enum InlineFlowItem {
    Object {
        text: SharedString,
        id: usize,
        renderer: Arc<InlineRenderer>,
        accessibility_label: SharedString,
        selected: Arc<Mutex<bool>>,
        style: gpui::HighlightStyle,
        link: Option<LinkMark>,
    },
    Text {
        state: Arc<Mutex<InlineState>>,
        text: SharedString,
        /// Shared with the paragraph's render cache and the flow's layout
        /// key, which compare them by pointer before element by element.
        links: Arc<[(Range<usize>, LinkMark)]>,
        highlights: Arc<[(Range<usize>, InlineHighlight)]>,
        /// Range highlight backgrounds, in this item's byte space. They are
        /// only painted, so unlike `highlights` they take no part in layout.
        backgrounds: Vec<(Range<usize>, RangePaint)>,
        /// The start of a pending reveal, when it is in this item.
        reveal: Option<RevealAt>,
    },
    Image {
        source: ImageSource,
        link: Option<LinkMark>,
        title: String,
        /// Shown, after a broken image icon, when the image cannot be loaded.
        alt: SharedString,
        width: Option<DefiniteLength>,
        height: Option<DefiniteLength>,
        vertical_align: VerticalAlign,
        /// The source the image was drawn from, for hit testing.
        span: Option<Range<usize>>,
    },
}

pub(crate) struct InlineFlowLayoutState {
    typography: InlineFlowTypography,
    frame_state: Rc<RefCell<InlineFlowFrameState>>,
    node_layouts: Rc<RefCell<FlowNodeLayouts>>,
}

/// The layouts one layout node was measured with. Per node, not per state:
/// two flows under the same id (the same document shown twice) share the
/// state's layouts but paint their own.
#[derive(Default, Clone)]
struct FlowNodeLayouts {
    /// What the measurements since the last paint returned, one per wrap
    /// width, the latest last. A sizing probe can follow the final one.
    measured: smallvec::SmallVec<[Rc<InlineFlowLayout>; 4]>,
    /// What was painted last, which is still the one to paint when GPUI kept
    /// the node's size without measuring it.
    painted: Option<Rc<InlineFlowLayout>>,
}

impl FlowNodeLayouts {
    fn push(&mut self, layout: Rc<InlineFlowLayout>) {
        self.measured
            .retain(|measured| measured.wrap_width != layout.wrap_width);
        if self.measured.len() >= LAYOUTS_PER_FLOW {
            self.measured.remove(0);
        }
        self.measured.push(layout);
    }

    /// Takes the layout to paint within `bounds_size`: of those measured since
    /// the last paint the one wrapped at its width, or else one of that size,
    /// and what was painted last only when none of them fits. A probe can have
    /// the final size and still differ, as an image sized in percent takes its
    /// width from the wrap width.
    ///
    /// The layouts the state shares are not looked at: another node's can fit
    /// too, and break its lines elsewhere.
    fn take_for_bounds(
        &mut self,
        bounds_size: Size<Pixels>,
        white_space: WhiteSpace,
    ) -> Option<Rc<InlineFlowLayout>> {
        let measured = || self.measured.iter().rev();
        let wraps = white_space == WhiteSpace::Normal;
        let layout = measured()
            .find(|layout| !wraps || layout.is_wrapped_at(bounds_size.width))
            .or_else(|| measured().find(|layout| layout.has_size(bounds_size)))
            .or_else(|| {
                (self.painted.iter()).find(|layout| {
                    layout.is_wrapped_at(bounds_size.width) || layout.has_size(bounds_size)
                })
            })
            .or_else(|| measured().chain(&self.painted).next())
            .cloned();
        self.measured.clear();
        self.painted = layout.clone();
        layout
    }
}

/// What GPUI compares to tell whether a flow still measures as it did in the
/// last frame. While it does, neither the flow nor the boxes around it are
/// laid out again. GPUI Fast keeps layouts without comparing keys.
struct FlowMeasureKey {
    frame_state: Rc<RefCell<InlineFlowFrameState>>,
    /// The state's [`InlineFlowFrameState::generation`] at the request.
    generation: usize,
    node_layouts: Rc<RefCell<FlowNodeLayouts>>,
}

impl PartialEq for FlowMeasureKey {
    /// Equal keys also hand over the node's layouts: GPUI may not measure the
    /// new element at all then, and this comparison is the only place that
    /// sees both it and the one it replaces.
    fn eq(&self, previous: &Self) -> bool {
        let same = Rc::ptr_eq(&self.frame_state, &previous.frame_state)
            && self.generation == previous.generation;
        if same && !Rc::ptr_eq(&self.node_layouts, &previous.node_layouts) {
            *self.node_layouts.borrow_mut() = previous.node_layouts.borrow().clone();
        }
        same
    }
}

/// What a flow keeps from one frame to the next, as GPUI element state under
/// the flow's id.
#[derive(Default)]
struct InlineFlowFrameState {
    /// One state per text fragment, by text-fragment index. A fragment's `Inline`
    /// retains its shaped text under its state (see `RetainedLayout`), so
    /// the state has to be the same one next frame for the text to be
    /// found; a fresh state per frame shaped every fragment again and left
    /// an entry in the table that nobody would take.
    fragment_states: Vec<Arc<Mutex<InlineState>>>,
    /// What `layouts` were laid out from. A frame whose items or typography
    /// differ starts over.
    key: Option<FlowLayoutKey>,
    /// Counts the changes of `key`, so that a flow can tell whether it was
    /// last measured with the current one. Every request counts for a flow
    /// with an image sized in percent: it can have one size at two wrap widths
    /// and still place the image elsewhere, so its size is no proof that the
    /// layout holds.
    generation: usize,
    /// The layouts of `key`, one per wrap width the flow was measured at,
    /// least recently used first. A frame that changes nothing finds every
    /// width here and wraps and shapes nothing; a resize replaces the
    /// widths it changes, not the ones still measured.
    layouts: Vec<Rc<InlineFlowLayout>>,
}

/// How many wrap widths a flow keeps a layout for. In one frame taffy
/// measures a flow at up to four: unconstrained, at its max-content width,
/// at its container's width and, in a box that shrinks to its text, at the
/// width it shrinks to. The same document shown twice shares the first two
/// and adds two of its own. A frame that measures more widths than are kept
/// evicts each one before it is measured again, and finds none.
const LAYOUTS_PER_FLOW: usize = 6;

impl InlineFlowFrameState {
    fn fragment_state(&mut self, fragment_ix: usize) -> Arc<Mutex<InlineState>> {
        if self.fragment_states.len() <= fragment_ix {
            self.fragment_states
                .resize_with(fragment_ix + 1, Default::default);
        }
        self.fragment_states[fragment_ix].clone()
    }

    /// Makes `key` the current one, dropping the layouts of another key.
    fn set_key(&mut self, key: FlowLayoutKey) {
        if !self
            .key
            .as_ref()
            .is_some_and(|current| current.matches(&key))
        {
            self.layouts.clear();
            self.generation += 1;
        } else if key.has_image_in_percent() {
            self.generation += 1;
        }
        self.key = Some(key);
    }

    /// The layout at `wrap_width`, if the key was laid out there already,
    /// which becomes the most recently used.
    fn layout_at(&mut self, wrap_width: Option<Pixels>) -> Option<Rc<InlineFlowLayout>> {
        let ix = self
            .layouts
            .iter()
            .position(|layout| layout.wrap_width == wrap_width)?;
        self.layouts[ix..].rotate_left(1);
        self.layouts.last().cloned()
    }

    /// Keeps `layout` as the most recently used, in place of the least
    /// recently used when the flow has been measured at more widths than it
    /// keeps.
    fn push_layout(&mut self, layout: Rc<InlineFlowLayout>) {
        if self.layouts.len() >= LAYOUTS_PER_FLOW {
            self.layouts.remove(0);
        }
        self.layouts.push(layout);
    }
}

/// Whether two lengths are the same but for post-layout edge snapping, which
/// moves an edge by less than one logical pixel.
fn is_close(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(1.)
}

impl InlineFlowLayout {
    fn is_wrapped_at(&self, width: Pixels) -> bool {
        self.wrap_width.is_some_and(|wrap| is_close(wrap, width))
    }

    fn has_size(&self, size: Size<Pixels>) -> bool {
        is_close(self.size.width, size.width) && is_close(self.size.height, size.height)
    }
}

/// Everything but the wrap width that a flow's layout depends on.
struct FlowLayoutKey {
    items: Vec<MeasureItem>,
    image_sizes: Vec<Option<Size<Pixels>>>,
    typography: InlineFlowTypography,
}

impl FlowLayoutKey {
    fn has_image_in_percent(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item,
                MeasureItem::Image {
                    width: Some(DefiniteLength::Fraction(_)),
                    ..
                }
            )
        })
    }

    fn matches(&self, other: &Self) -> bool {
        self.items.len() == other.items.len()
            && self
                .items
                .iter()
                .zip(&other.items)
                .all(|(item, other)| item.same_layout_input(other))
            && self.image_sizes == other.image_sizes
            && self.typography == other.typography
    }
}

/// Resolved before the layout is requested, while the parent's text-style
/// and rem stacks are still active.
#[derive(Clone, PartialEq)]
struct InlineFlowTypography {
    text_style: TextStyle,
    rem_size: Pixels,
    line_height: Pixels,
    /// Line heights and glyph metrics snap to device pixels, so a layout made
    /// at another scale factor (the window moved to another display) is stale.
    scale_factor: f32,
}

#[derive(Default)]
pub(super) struct InlineFlowLayout {
    fragments: Vec<PositionedFragment>,
    /// Each line's number of fragments and the width of its text, laid out
    /// from the left for `text_align` to move within the flow's bounds.
    lines: Vec<(usize, Pixels)>,
    empty_lines: Vec<(usize, Bounds<Pixels>)>,
    size: Size<Pixels>,
    wrap_width: Option<Pixels>,
}

impl InlineFlowLayout {
    /// Where the text of a flow at `bounds` starts and ends, in the middle of
    /// its first and its last row.
    pub(super) fn text_ends(
        &self,
        align: TextAlign,
        bounds: Bounds<Pixels>,
    ) -> Option<(gpui::Point<Pixels>, gpui::Point<Pixels>)> {
        let lefts = self.lines.iter().flat_map(|(count, width)| {
            let left = aligned_row_left(align, bounds.size.width, *width).max(Pixels::ZERO);
            std::iter::repeat_n(left, *count)
        });
        let mut texts = lefts
            .zip(&self.fragments)
            .filter_map(|(left, fragment)| match fragment {
                PositionedFragment::Text { origin, size, .. } => Some(Bounds::new(
                    bounds.origin + point(left, px(0.)) + *origin,
                    *size,
                )),
                _ => None,
            });
        let first = texts.next()?;
        let last = texts.last().unwrap_or(first);
        Some((
            point(first.left(), first.center().y),
            point(last.right(), last.center().y),
        ))
    }
}

enum PositionedFragment {
    Object {
        item_ix: usize,
        origin: gpui::Point<Pixels>,
        object: Box<MeasuredInlineObject>,
        selection_bounds: Bounds<Pixels>,
    },
    Text {
        item_ix: usize,
        origin: gpui::Point<Pixels>,
        size: Size<Pixels>,
        source_range: Range<usize>,
        font_size: Pixels,
        text: SharedString,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, InlineHighlight)>,
        selection_bounds: Bounds<Pixels>,
        /// The rounded box behind a code span, relative to the flow.
        code_background: Option<CodeBox>,
    },
    Image {
        item_ix: usize,
        origin: gpui::Point<Pixels>,
        size: Size<Pixels>,
    },
}

/// The union of the rows of `fragments`, in window coordinates, spanning
/// the flow's width, with the heights of the first and last rows.
fn paragraph_rows<'a>(
    fragments: impl IntoIterator<Item = &'a PositionedFragment>,
    bounds: Bounds<Pixels>,
) -> ParagraphRows {
    let rows = fragments.into_iter().filter_map(|fragment| match fragment {
        PositionedFragment::Object {
            selection_bounds, ..
        }
        | PositionedFragment::Text {
            selection_bounds, ..
        } => Some(*selection_bounds),
        PositionedFragment::Image { .. } => None,
    });
    let mut first: Option<Bounds<Pixels>> = None;
    let mut last: Option<Bounds<Pixels>> = None;
    for row in rows {
        if first.is_none_or(|first| row.top() < first.top()) {
            first = Some(row);
        }
        if last.is_none_or(|last| row.bottom() > last.bottom()) {
            last = Some(row);
        }
    }
    let (Some(first), Some(last)) = (first, last) else {
        return ParagraphRows::single(bounds);
    };
    ParagraphRows {
        bounds: Bounds::from_corners(
            point(bounds.left(), bounds.top() + first.top()),
            point(bounds.right(), bounds.top() + last.bottom()),
        ),
        first_row_height: first.size.height,
        last_row_height: last.size.height,
    }
}

/// The rows a triple click selects for each of `fragments`: those of the
/// line between hard breaks it is laid out on, across every piece (text,
/// code, links, emphasis, objects) on them, as a browser selects a line
/// that ends at a `<br>`.
fn line_rows_of_fragments(
    items: &[InlineFlowItem],
    fragments: &[PositionedFragment],
    bounds: Bounds<Pixels>,
) -> smallvec::SmallVec<[ParagraphRows; 4]> {
    // A soft wrap never changes what a triple click selects. Most flows
    // have one text item and no hard breaks, so keep the common case local.
    let mut starts = smallvec::SmallVec::<[usize; 1]>::with_capacity(items.len());
    let mut breaks = Vec::new();
    let mut at = 0;
    for item in items {
        starts.push(at);
        match item {
            InlineFlowItem::Text { text, .. } => {
                breaks.extend(text.match_indices('\n').map(|(ix, _)| at + ix));
                at += text.len();
            }
            InlineFlowItem::Object { .. } | InlineFlowItem::Image { .. } => at += IMAGE_LEN,
        }
    }
    if breaks.is_empty() {
        return smallvec::smallvec![paragraph_rows(fragments, bounds); fragments.len()];
    }
    let lines = fragments
        .iter()
        .map(|fragment| {
            let offset = match fragment {
                PositionedFragment::Text {
                    item_ix,
                    source_range,
                    ..
                } => starts[*item_ix] + source_range.start,
                PositionedFragment::Object { item_ix, .. }
                | PositionedFragment::Image { item_ix, .. } => starts[*item_ix],
            };
            breaks.partition_point(|newline| *newline < offset)
        })
        .collect::<Vec<_>>();
    let mut rows_of_line = vec![None; breaks.len() + 1];
    lines
        .iter()
        .map(|&line| {
            *rows_of_line[line].get_or_insert_with(|| {
                paragraph_rows(
                    fragments
                        .iter()
                        .zip(&lines)
                        .filter(|(_, other)| **other == line)
                        .map(|(fragment, _)| fragment),
                    bounds,
                )
            })
        })
        .collect::<Vec<_>>()
        .into()
}

enum MeasureItem {
    Object {
        text: SharedString,
        id: usize,
        renderer: Arc<InlineRenderer>,
        style: gpui::HighlightStyle,
    },
    Text {
        text: SharedString,
        links: Arc<[(Range<usize>, LinkMark)]>,
        highlights: Arc<[(Range<usize>, InlineHighlight)]>,
    },
    Image {
        source: ImageSource,
        alt: SharedString,
        width: Option<DefiniteLength>,
        height: Option<DefiniteLength>,
        vertical_align: VerticalAlign,
    },
}

struct LineFragmentLayout {
    item_ix: usize,
    kind: LineFragmentKind,
    size: Size<Pixels>,
    source_range: Range<usize>,
    baseline: Pixels,
}

enum LineFragmentKind {
    Object(Box<MeasuredInlineObject>),
    Text {
        font_size: Pixels,
        text: SharedString,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, InlineHighlight)>,
        /// The code span's box, relative to the fragment.
        code_background: Option<CodeBox>,
    },
    Image,
}

/// The rounded box behind an inline code span, with its optional ring.
#[derive(Clone, Debug)]
struct CodeBox {
    bounds: Bounds<Pixels>,
    style: Arc<StyleRefinement>,
}

impl CodeBox {
    fn offset(self, by: gpui::Point<Pixels>) -> Self {
        Self {
            bounds: Bounds::new(by + self.bounds.origin, self.bounds.size),
            ..self
        }
    }
}

/// Atom decorations are overlays so they remain visible over opaque content.
pub(super) struct FlowPaintItem {
    element: AnyElement,
    background: Option<CodeBox>,
    overlays: Vec<(Bounds<Pixels>, Hsla)>,
    /// Where an image is drawn and the source it was drawn from.
    image: Option<(Bounds<Pixels>, Range<usize>)>,
}

impl InlineFlow {
    pub(super) fn new(
        id: impl Into<ElementId>,
        items: Vec<InlineFlowItem>,
        link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    ) -> Self {
        Self {
            id: id.into(),
            items,
            link_click_handler,
            editor_key: None,
        }
    }

    pub(super) fn editor_key(mut self, key: Option<u64>) -> Self {
        if let Some(key) = key {
            self.id = ("editor-leaf", key).into();
        }
        self.editor_key = key;
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn image_element(
        ix: usize,
        source: &ImageSource,
        link: &Option<LinkMark>,
        _title: &str,
        alt: &SharedString,
        text_style: &TextStyle,
        rem_size: Pixels,
        size: Size<Pixels>,
        link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    ) -> AnyElement {
        let alt = alt.clone();
        let text_style = text_style.clone();
        img(source.clone())
            .id(ix)
            .object_fit(ObjectFit::Contain)
            .max_w(relative(1.))
            .w(size.width)
            .h(size.height)
            .with_fallback(move || broken_image(alt.clone(), &text_style, rem_size))
            .when_some(link.clone(), |this, link| {
                linked_image(this, link.url, link_click_handler)
            })
            .into_any_element()
    }
}

impl Element for InlineFlow {
    type RequestLayoutState = InlineFlowLayoutState;
    type PrepaintState = (Vec<FlowPaintItem>, bool);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let frame_state = window.with_optional_element_state(id, |state, _| {
            let state: Rc<RefCell<InlineFlowFrameState>> = state.flatten().unwrap_or_default();
            (state.clone(), Some(state))
        });
        let measure_items = self.items.iter().map(MeasureItem::from).collect::<Vec<_>>();
        // A measured-layout callback runs after the parent's text-style stack
        // is gone. Capture every resolved typography input while this element
        // is still requested under its Markdown block (notably headings).
        let typography = InlineFlowTypography {
            text_style: window.text_style(),
            rem_size: window.rem_size(),
            line_height: window.line_height(),
            scale_factor: window.scale_factor(),
        };
        let image_sizes = measure_items
            .iter()
            .enumerate()
            .map(|(ix, item)| match item {
                MeasureItem::Image {
                    source,
                    alt,
                    width,
                    height,
                    ..
                } => measure_image_size(
                    ix,
                    source,
                    alt,
                    *width,
                    *height,
                    &typography.text_style,
                    typography.line_height,
                    typography.rem_size,
                    window,
                    cx,
                ),
                MeasureItem::Text { .. } | MeasureItem::Object { .. } => None,
            })
            .collect::<Vec<_>>();
        let objects = prepare_objects(&measure_items, &typography.text_style, window, cx);
        frame_state.borrow_mut().set_key(FlowLayoutKey {
            items: measure_items,
            image_sizes,
            typography: typography.clone(),
        });
        let layout_state = InlineFlowLayoutState {
            typography: typography.clone(),
            frame_state: frame_state.clone(),
            node_layouts: Rc::default(),
        };
        let node_layouts = layout_state.node_layouts.clone();
        let key = FlowMeasureKey {
            frame_state: frame_state.clone(),
            generation: frame_state.borrow().generation,
            node_layouts: node_layouts.clone(),
        };

        let layout_id = window.request_keyed_measured_layout(Default::default(), key, {
            move |known_dimensions, available_space, window, cx| {
                #[cfg(test)]
                FLOW_MEASURES.with(|measures| measures.set(measures.get() + 1));
                let wrap_width = if typography.text_style.white_space == WhiteSpace::Normal {
                    known_dimensions.width.or(match available_space.width {
                        AvailableSpace::Definite(width) => Some(width),
                        _ => None,
                    })
                } else {
                    None
                };
                let mut state = frame_state.borrow_mut();
                if let Some(layout) = state.layout_at(wrap_width) {
                    let size = layout.size;
                    node_layouts.borrow_mut().push(layout);
                    return size;
                }
                let state = &mut *state;
                let key = state.key.as_ref().expect("set by request_layout");
                let layout = window.with_rem_size(Some(typography.rem_size), |window| {
                    window.with_text_style(
                        Some(typography.text_style.subtract(&Default::default())),
                        |window| {
                            layout_measured_flow(
                                &key.items,
                                &key.image_sizes,
                                &objects,
                                &typography.text_style,
                                wrap_width,
                                window,
                                cx,
                            )
                        },
                    )
                });
                let size = layout.size;
                let layout = Rc::new(layout);
                node_layouts.borrow_mut().push(layout.clone());
                state.push_layout(layout);
                size
            }
        });

        (layout_id, layout_state)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Only the offscreen path checks individual fragments. A link
        // still needs its tab stop, even in a paragraph outside the mask.
        let line_height = request_layout.typography.line_height;
        let skip = self.editor_key.is_none()
            && !window.is_a11y_active()
            && crate::GlobalState::global(cx)
                .read_text_view_state(|view| {
                    view.read(cx)
                        .can_skip_offscreen_text(bounds, line_height, cx)
                })
                .unwrap_or(false);
        if skip {
            self.prepaint_fragments::<true>(bounds, request_layout, window, cx)
        } else {
            self.prepaint_fragments::<false>(bounds, request_layout, window, cx)
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        (prepaint, skipped): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut preserve_selection = false;
        let mut hit_test_view = None;
        let register_layout = |state: &TextViewState| {
            if let Some(layout) = &request_layout.node_layouts.borrow().painted {
                let align = request_layout.typography.text_style.text_align;
                let layout = OffscreenLayout::Flow(layout.clone(), align, bounds);
                state.register_offscreen_layout(layout);
            }
        };
        crate::GlobalState::global(cx).read_text_view_state(|view| {
            let state = view.read(cx);
            preserve_selection = state.preserve_inline_selection;
            // Images record where they painted only for hit testing.
            if state.selection_adapter.records_hit_test() {
                hit_test_view = Some(view.clone());
            }
            // A drag can cross an entire offscreen flow and copy before
            // the next paint. Retain its source without laying out each fragment.
            if *skipped {
                for item in &self.items {
                    if let InlineFlowItem::Text { state: source, .. } = item {
                        state.register_offscreen_text(source, bounds, cx);
                    }
                }
                register_layout(state);
            }
        });
        for item in &self.items {
            if !preserve_selection
                && let InlineFlowItem::Text { state, .. } = item
                && let Ok(mut state) = state.lock()
            {
                state.selection = None;
            }
        }
        let radius = crate::Theme::global(cx).tokens.radius.sm;
        for FlowPaintItem {
            element,
            background,
            overlays,
            image,
        } in prepaint.iter_mut()
        {
            if let Some(((bounds, span), view)) = image.as_ref().zip(hit_test_view.as_ref()) {
                view.read(cx)
                    .selection_adapter
                    .register_image(*bounds, span.clone());
            }
            if let Some(code) = background {
                let mut style = gpui::Style::default();
                style.corner_radii = gpui::Corners {
                    top_left: radius.into(),
                    top_right: radius.into(),
                    bottom_left: radius.into(),
                    bottom_right: radius.into(),
                };
                style.refine(&code.style);
                style.paint(code.bounds, window, cx, |_, _| {});
            }
            element.paint(window, cx);
            for (bounds, color) in overlays {
                window.paint_quad(gpui::fill(*bounds, *color));
            }
        }
        if *skipped && !prepaint.is_empty() {
            crate::GlobalState::global(cx)
                .read_text_view_state(|view| register_layout(view.read(cx)));
        }
    }
}

impl InlineFlow {
    /// Prepaints the fragments, and says whether any text was skipped.
    fn prepaint_fragments<const OFFSCREEN: bool>(
        &mut self,
        bounds: Bounds<Pixels>,
        request_layout: &InlineFlowLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> (Vec<FlowPaintItem>, bool) {
        let frame_state = &request_layout.frame_state;
        let typography = &request_layout.typography;
        let text_style = &typography.text_style;
        let Some(layout) = request_layout
            .node_layouts
            .borrow_mut()
            .take_for_bounds(bounds.size, text_style.white_space)
        else {
            return (Vec::new(), false);
        };
        let mut skipped = false;
        let mut elements = if OFFSCREEN {
            Vec::new()
        } else {
            Vec::with_capacity(layout.fragments.len())
        };
        // Lines are laid out from the left. Like GPUI's text, the flow lines
        // them up within the width it is given, from its left edge when a
        // line overflows.
        let align = text_style.text_align;
        let line_left =
            |width: Pixels| aligned_row_left(align, bounds.size.width, width).max(Pixels::ZERO);
        let fragment_lefts = match align {
            TextAlign::Left => Vec::new(),
            _ => layout
                .lines
                .iter()
                .flat_map(|(count, width)| std::iter::repeat_n(line_left(*width), *count))
                .collect(),
        };

        // A reveal goes to the fragment it starts in. A line break lays out
        // no fragment, so a reveal starting on one, or on an empty line, goes
        // to the next fragment of its text, or to the last when none follows.
        let reveal_fragment = layout
            .fragments
            .iter()
            .enumerate()
            .filter_map(|(ix, fragment)| {
                let PositionedFragment::Text {
                    item_ix,
                    source_range,
                    ..
                } = fragment
                else {
                    return None;
                };
                let InlineFlowItem::Text {
                    reveal: Some(reveal),
                    ..
                } = &self.items[*item_ix]
                else {
                    return None;
                };
                Some((ix, source_range.end > reveal.offset()))
            })
            .reduce(|found, next| if found.1 { found } else { next })
            .map(|(ix, _)| ix);

        // Editor leaf byte offset where each item starts: text items count
        // their bytes, images and custom nodes one U+FFFC.
        let editor = self.editor_key.zip(super::editor_seam::current());
        // Ordinary TextViews do not allocate editor bookkeeping.
        let item_starts: Vec<usize> = if let Some((key, sink)) = &editor {
            sink.begin_pieces(*key);
            let mut at = 0;
            self.items
                .iter()
                .map(|item| {
                    let start = at;
                    at += match item {
                        InlineFlowItem::Text { text, .. } => text.len(),
                        _ => EDITOR_ATOM_LEN,
                    };
                    start
                })
                .collect()
        } else {
            Vec::new()
        };
        if let Some((key, sink)) = &editor {
            for (start, line_bounds) in &layout.empty_lines {
                // Flow layout uses a one-byte object placeholder; the public
                // leaf coordinate space uses the three-byte U+FFFC instead.
                let mut flow_start = 0;
                let mut leaf_start = 0;
                for item in &self.items {
                    let len = match item {
                        InlineFlowItem::Text { text, .. } => text.len(),
                        _ => IMAGE_LEN,
                    };
                    if flow_start + len > *start {
                        break;
                    }
                    flow_start += len;
                    leaf_start += match item {
                        InlineFlowItem::Text { text, .. } => text.len(),
                        _ => EDITOR_ATOM_LEN,
                    };
                }
                sink.report_empty_piece(
                    *key,
                    leaf_start + start - flow_start,
                    Bounds::new(
                        bounds.origin + line_bounds.origin + point(line_left(Pixels::ZERO), px(0.)),
                        line_bounds.size,
                    ),
                );
            }
        }
        let decorations = editor.as_ref().map(|(key, sink)| sink.backgrounds(*key));
        let report_box = |item_ix: usize, bounds: Bounds<Pixels>| {
            let mut overlays = Vec::new();
            if let Some((key, sink)) = &editor {
                let start = item_starts[item_ix];
                let end = start + EDITOR_ATOM_LEN;
                sink.report_box_piece(*key, start..end, bounds);
                for (range, color) in decorations.as_deref().unwrap_or_default() {
                    if range.start < range.end && range.start < end && range.end > start {
                        overlays.push((bounds, *color));
                    }
                }
            }
            overlays
        };

        // A triple click anywhere in the flow selects the line between hard
        // breaks it lands on, every row of it, as it does in a paragraph of
        // plain text: the whole paragraph when it has no hard break.
        let line_rows = line_rows_of_fragments(&self.items, &layout.fragments, bounds);
        let mut text_fragment_count = 0;
        for (fragment_ix, fragment) in layout.fragments.iter().enumerate() {
            let flow_origin = bounds.origin
                + point(
                    fragment_lefts.get(fragment_ix).copied().unwrap_or_default(),
                    px(0.),
                );
            match fragment {
                PositionedFragment::Object {
                    item_ix,
                    origin,
                    object,
                    selection_bounds,
                } => {
                    let InlineFlowItem::Object {
                        text,
                        id,
                        accessibility_label,
                        selected,
                        link,
                        ..
                    } = &self.items[*item_ix]
                    else {
                        continue;
                    };
                    let object_size = object.metrics.size;
                    let overlays =
                        report_box(*item_ix, Bounds::new(flow_origin + *origin, object_size));
                    let mut element = InlineObject::new(
                        ("inline-object", *id),
                        text.clone(),
                        accessibility_label.clone(),
                        (**object).clone(),
                        selected.clone(),
                        Bounds::new(flow_origin + selection_bounds.origin, selection_bounds.size),
                        line_rows[fragment_ix],
                    )
                    .link(link.clone(), self.link_click_handler.clone())
                    .into_any_element();
                    element.prepaint_as_root(
                        flow_origin + *origin,
                        size(
                            AvailableSpace::Definite(object_size.width),
                            AvailableSpace::Definite(object_size.height),
                        ),
                        window,
                        cx,
                    );
                    elements.push(FlowPaintItem {
                        element,
                        background: None,
                        overlays,
                        image: None,
                    });
                }
                PositionedFragment::Text {
                    item_ix,
                    origin,
                    size: fragment_size,
                    source_range,
                    font_size,
                    text,
                    links,
                    highlights,
                    selection_bounds,
                    code_background,
                } => {
                    let InlineFlowItem::Text {
                        state: source_state,
                        backgrounds,
                        reveal,
                        ..
                    } = &self.items[*item_ix]
                    else {
                        continue;
                    };
                    let (origin, fragment_size, font_size) = (*origin, *fragment_size, *font_size);
                    // Keep indices stable so a focused link retains its handle
                    // when earlier fragments leave the viewport.
                    let index = text_fragment_count;
                    text_fragment_count += 1;
                    if OFFSCREEN && links.is_empty() && reveal.is_none() {
                        skipped = true;
                        continue;
                    }
                    let state = frame_state.borrow_mut().fragment_state(index);
                    if let Ok(mut state) = state.lock() {
                        state.set_text(text.clone());
                    }

                    let insets = code_insets(highlights, font_size, window.rem_size());
                    let background = code_background
                        .as_ref()
                        .map(|code| code.clone().offset(flow_origin));
                    // The fragment's typography: the flow's style at the
                    // fragment's size, on one line. Fragments are already
                    // wrapped, so this leaf must not wrap independently.
                    let mut fragment_style = text_style.clone();
                    fragment_style.font_size = font_size.into();
                    fragment_style.line_height =
                        (fragment_size.height - insets.top - insets.bottom).into();
                    fragment_style.white_space = WhiteSpace::Nowrap;
                    fragment_style.text_align = TextAlign::Left;
                    let layout_style = fragment_style.subtract(&Default::default());
                    let element = Inline::new(
                        state,
                        links.clone(),
                        highlights.clone(),
                        self.link_click_handler.clone(),
                    )
                    .selection_source(source_state.clone(), source_range.clone())
                    .range_backgrounds(slice_ranges(
                        backgrounds,
                        source_range.start,
                        source_range.end,
                        |range, color| (range, *color),
                    ))
                    .reveal(
                        reveal
                            .as_ref()
                            .filter(|_| reveal_fragment == Some(fragment_ix))
                            .map(|reveal| reveal.clamp(source_range.start, source_range.end)),
                    )
                    .text_style(fragment_style);
                    let element = element.editor_piece(
                        editor
                            .as_ref()
                            .map(|(key, _)| (*key, item_starts[*item_ix] + source_range.start)),
                    );
                    let mut element = element
                        .selection_bounds(Bounds::new(
                            point(bounds.left(), bounds.top() + selection_bounds.top()),
                            size(bounds.size.width, selection_bounds.size.height),
                        ))
                        .cursor_bounds(Bounds::new(
                            flow_origin + selection_bounds.origin,
                            selection_bounds.size,
                        ))
                        .paragraph_rows(line_rows[fragment_ix])
                        .paint_origin(flow_origin + origin + point(insets.left, insets.top))
                        .into_any_element();
                    // The `Inline` is its own layout root, with no box around
                    // it: its text measures with the window's text style, so
                    // the fragment's style is pushed for the layout.
                    window.with_rem_size(Some(typography.rem_size), |window| {
                        window.with_text_style(Some(layout_style), |window| {
                            element.prepaint_as_root(
                                flow_origin + origin + point(insets.left, insets.top),
                                size(
                                    AvailableSpace::Definite(
                                        fragment_size.width - insets.left - insets.right,
                                    ),
                                    AvailableSpace::Definite(
                                        fragment_size.height - insets.top - insets.bottom,
                                    ),
                                ),
                                window,
                                cx,
                            );
                        });
                    });
                    elements.push(FlowPaintItem {
                        element,
                        background,
                        overlays: Vec::new(),
                        image: None,
                    });
                }
                PositionedFragment::Image {
                    item_ix,
                    origin,
                    size: fragment_size,
                } => {
                    let InlineFlowItem::Image {
                        source,
                        link,
                        title,
                        alt,
                        span,
                        ..
                    } = &self.items[*item_ix]
                    else {
                        continue;
                    };
                    let (origin, fragment_size) = (*origin, *fragment_size);
                    let image_bounds = Bounds::new(flow_origin + origin, fragment_size);
                    let overlays = report_box(*item_ix, image_bounds);
                    let mut element = Self::image_element(
                        elements.len(),
                        source,
                        link,
                        title.as_str(),
                        alt,
                        text_style,
                        window.rem_size(),
                        fragment_size,
                        self.link_click_handler.clone(),
                    );
                    element.prepaint_as_root(
                        flow_origin + origin,
                        size(
                            AvailableSpace::Definite(fragment_size.width),
                            AvailableSpace::Definite(fragment_size.height),
                        ),
                        window,
                        cx,
                    );
                    elements.push(FlowPaintItem {
                        element,
                        background: None,
                        overlays,
                        image: span.clone().map(|span| (image_bounds, span)),
                    });
                }
            }
        }

        frame_state
            .borrow_mut()
            .fragment_states
            .truncate(text_fragment_count);

        (elements, skipped)
    }
}

impl From<&InlineFlowItem> for MeasureItem {
    fn from(item: &InlineFlowItem) -> Self {
        match item {
            InlineFlowItem::Object {
                text,
                id,
                renderer,
                style,
                ..
            } => Self::Object {
                text: text.clone(),
                id: *id,
                renderer: renderer.clone(),
                style: *style,
            },
            InlineFlowItem::Text {
                state: _,
                text,
                links,
                highlights,
                ..
            } => MeasureItem::Text {
                text: text.clone(),
                links: links.clone(),
                highlights: highlights.clone(),
            },
            InlineFlowItem::Image {
                source,
                alt,
                width,
                height,
                vertical_align,
                ..
            } => MeasureItem::Image {
                source: source.clone(),
                alt: alt.clone(),
                width: *width,
                height: *height,
                vertical_align: *vertical_align,
            },
        }
    }
}

impl MeasureItem {
    fn len(&self) -> usize {
        match self {
            MeasureItem::Text { text, .. } => text.len(),
            MeasureItem::Image { .. } | MeasureItem::Object { .. } => IMAGE_LEN,
        }
    }

    /// Whether `other` lays out the same as this item. An object is
    /// rendered anew every frame, so a flow with one is never reused.
    ///
    /// A paragraph that has not changed hands over the text, links and
    /// highlights it cached, so finding the same ones is a pointer
    /// comparison; only rebuilt ones are compared element by element.
    fn same_layout_input(&self, other: &Self) -> bool {
        match (self, other) {
            (
                MeasureItem::Text {
                    text,
                    links,
                    highlights,
                },
                MeasureItem::Text {
                    text: other_text,
                    links: other_links,
                    highlights: other_highlights,
                },
            ) => {
                (std::ptr::eq::<str>(&**text, &**other_text) || text == other_text)
                    && (Arc::ptr_eq(links, other_links) || links == other_links)
                    && (Arc::ptr_eq(highlights, other_highlights) || highlights == other_highlights)
            }
            (
                MeasureItem::Image {
                    alt,
                    width,
                    height,
                    vertical_align,
                    ..
                },
                MeasureItem::Image {
                    alt: other_alt,
                    width: other_width,
                    height: other_height,
                    vertical_align: other_vertical_align,
                    ..
                },
            ) => {
                alt == other_alt
                    && width == other_width
                    && height == other_height
                    && vertical_align == other_vertical_align
            }
            _ => false,
        }
    }
}

/// Intrinsic width for table sizing, using the same objects and wrapping inputs as painting.
pub(super) fn intrinsic_width(
    items: &[InlineFlowItem],
    window: &mut Window,
    cx: &mut App,
) -> Pixels {
    let items = items.iter().map(MeasureItem::from).collect::<Vec<_>>();
    let line_height = window.line_height();
    let rem_size = window.rem_size();
    let text_style = window.text_style();
    let images = items
        .iter()
        .enumerate()
        .map(|(ix, item)| match item {
            MeasureItem::Image {
                source,
                alt,
                width,
                height,
                ..
            } => measure_image_size(
                ix,
                source,
                alt,
                *width,
                *height,
                &text_style,
                line_height,
                rem_size,
                window,
                cx,
            ),
            _ => None,
        })
        .collect::<Vec<_>>();
    layout_flow(&items, &images, &text_style, None, window, cx)
        .size
        .width
}

fn prepare_objects(
    items: &[MeasureItem],
    text_style: &TextStyle,
    window: &mut Window,
    cx: &mut App,
) -> Vec<Option<MeasuredInlineObject>> {
    items
        .iter()
        .map(|item| match item {
            MeasureItem::Object {
                text,
                id,
                renderer,
                style,
            } => {
                let style = text_style.clone().highlight(*style);
                let context = super::InlineRenderContext::new(style.clone(), window.rem_size());
                // Must be the id `InlineObject` paints under: GPUI asserts a
                // stateful child (a plugin's HoverCard) sees the same id path
                // in request_layout as in prepaint, and the element is laid
                // out here but painted inside `InlineObject`.
                Some(window.with_id(("inline-object", *id), |window| {
                    let element = window
                        .with_text_style(Some(style.subtract(&Default::default())), |window| {
                            renderer(&context, window, cx)
                        });
                    MeasuredInlineObject::measure(text, element, &style, window, cx)
                }))
            }
            _ => None,
        })
        .collect()
}

fn layout_flow(
    items: &[MeasureItem],
    image_sizes: &[Option<Size<Pixels>>],
    text_style: &TextStyle,
    wrap_width: Option<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> InlineFlowLayout {
    let objects = prepare_objects(items, text_style, window, cx);
    layout_measured_flow(
        items,
        image_sizes,
        &objects,
        text_style,
        wrap_width,
        window,
        cx,
    )
}

#[cfg(test)]
thread_local! {
    /// How many flows were laid out (wrapped and shaped) on this thread.
    pub(super) static FLOW_LAYOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times GPUI asked a flow for its size on this thread.
    static FLOW_MEASURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many items, wrap fragments, spans and ranges laying out a flow's
    /// lines looked at on this thread. A line's share must not grow with the
    /// rest of its paragraph.
    pub(super) static LINE_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts `units` of line work for the tests (`LINE_WORK`).
fn count_line_work(units: usize) {
    #[cfg(test)]
    LINE_WORK.with(|work| work.set(work.get() + units));
    #[cfg(not(test))]
    let _ = units;
}

fn layout_measured_flow(
    items: &[MeasureItem],
    image_sizes: &[Option<Size<Pixels>>],
    prepared_objects: &[Option<MeasuredInlineObject>],
    text_style: &TextStyle,
    wrap_width: Option<Pixels>,
    window: &mut Window,
    _cx: &mut App,
) -> InlineFlowLayout {
    #[cfg(test)]
    FLOW_LAYOUTS.with(|layouts| layouts.set(layouts.get() + 1));
    let rem_size = window.rem_size();
    let line_height = plain_line_height(text_style, rem_size, window);
    let font_size = text_style.font_size.to_pixels(rem_size);
    let flow = FlowItems::new(items, font_size, rem_size);
    if flow.len() == 0 {
        return InlineFlowLayout::default();
    }

    let objects = prepared_objects
        .iter()
        .map(|object| object.clone().map(|object| object.fit_text(wrap_width)))
        .collect::<Vec<_>>();
    // An image wider than the wrap is narrowed to it, in its ratio, as
    // `max-width: 100%` narrows an `<img>`; text objects
    // already fit above. The measured sizes stay cached: this makes a
    // per-layout copy, as `fit_text` does for objects.
    let image_sizes = items
        .iter()
        .zip(image_sizes)
        .map(|(item, measured)| {
            let MeasureItem::Image { width, height, .. } = item else {
                return None;
            };
            let width = match *width {
                Some(DefiniteLength::Fraction(fraction)) => {
                    wrap_width.map(|wrap_width| (wrap_width * fraction).into())
                }
                width => width,
            };
            let mut size = image_size(width, *height, *measured, line_height, rem_size);
            if let Some(wrap_width) = wrap_width
                && size.width > wrap_width
            {
                size.height *= wrap_width / size.width;
                size.width = wrap_width;
            }
            Some(size)
        })
        .collect::<Vec<_>>();
    let line_ranges = line_ranges(
        &flow,
        &image_sizes,
        &objects,
        text_style,
        wrap_width,
        window,
    );
    let mut fragments = Vec::new();
    let mut lines = Vec::with_capacity(line_ranges.len());
    let mut empty_lines = Vec::new();
    let mut max_width = Pixels::ZERO;
    let mut y = Pixels::ZERO;

    // `LineLayout` is the metric source used by the text paint path. Its
    // descent is normalized positive by native backends, whereas
    // `FontMetrics::descent` remains signed. Start with the same shaped
    // body metrics used below for every text fragment rather than mixing
    // those two conventions through `TextSystem::baseline_offset`.
    let body_runs = text_runs(1, text_style, &[]);
    let body_line = shape_line(" ".into(), font_size, &body_runs, window);
    let body_baseline = centered_baseline(&body_line, line_height);
    // Like a plain text line, the body line box is the line height even
    // when the font's glyphs are taller; runs may overflow it as far as
    // body glyphs do.
    let body_overflow_above = (body_line.ascent - body_baseline).max(Pixels::ZERO);
    let body_overflow_below = (body_line.descent - (line_height - body_baseline)).max(Pixels::ZERO);

    for LineRange {
        range: line_range,
        fit_width,
    } in line_ranges
    {
        let mut line_fragments = Vec::new();
        let mut line_width = Pixels::ZERO;
        // The width of the line's trailing spaces, left out of `line_width`
        // so that `text_align` places the line by its visible text.
        let mut trailing_width = Pixels::ZERO;
        let mut line_ascent = body_baseline;
        let mut line_descent = line_height - body_baseline;
        // `top` and `bottom` images align with the whole line box, which is
        // known only once every other fragment of the line is placed.
        let mut line_aligned = Vec::new();

        for (item_ix, item, item_range) in flow.over(&line_range) {
            let (item_start, item_end) = (item_range.start, item_range.end);
            match item {
                MeasureItem::Text { text, .. } => {
                    let ranges = flow.text_ranges(item_ix);
                    let local_start = line_range.start.max(item_start) - item_start;
                    let local_end = line_range.end.min(item_end) - item_start;
                    for (segment, scale) in ranges.sizes().overlapping(local_start..local_end) {
                        let start = local_start.max(segment.start);
                        let end = local_end.min(segment.end);
                        if start >= end {
                            continue;
                        }
                        let subtext = SharedString::from(text[start..end].to_string());
                        let mut highlights = slice_ranges(
                            ranges.highlights.overlapping(start..end),
                            start,
                            end,
                            |range, style| (range, style.clone()),
                        );
                        let links = slice_ranges(
                            ranges.links.overlapping(start..end),
                            start,
                            end,
                            |range, link| (range, link.clone()),
                        );
                        let runs = text_runs(subtext.len(), text_style, &highlights);
                        let segment_font_size = font_size * *scale;
                        let shaped_line =
                            shape_line(subtext.clone(), segment_font_size, &runs, window);
                        let is_code = highlights.iter().any(|(_, h)| h.code_style.is_some());
                        let insets = code_insets(&highlights, segment_font_size, window.rem_size());
                        let width = shaped_line.width() + insets.left + insets.right;
                        // Measure the run by its glyph box. The body strut already
                        // carries the line's leading, so a run only has to fit its
                        // glyphs: leading of its own would make a smaller or
                        // differently proportioned run, such as inline code, push
                        // its line taller than a plain one. Positioning grows the
                        // box back to the line. The compact code background is
                        // painted independently.
                        let glyph_size = size(
                            width,
                            shaped_line.ascent + shaped_line.descent + insets.top + insets.bottom,
                        );
                        let baseline = shaped_line.ascent + insets.top;
                        let code_background = is_code
                            .then(|| {
                                code_background(
                                    &shaped_line,
                                    &runs,
                                    segment_font_size,
                                    &mut highlights,
                                    glyph_size,
                                    baseline,
                                    window,
                                )
                            })
                            .flatten();
                        line_ascent = line_ascent.max(baseline - body_overflow_above);
                        line_descent =
                            line_descent.max(glyph_size.height - baseline - body_overflow_below);
                        let trailing = subtext.len() - subtext.trim_end_matches(' ').len();
                        if trailing > 0 && item_start + end == line_range.end {
                            let visible = shaped_line.x_for_index(subtext.len() - trailing)
                                + insets.left
                                + insets.right;
                            line_width += visible;
                            trailing_width = width - visible;
                        } else {
                            line_width += width;
                        }
                        line_fragments.push(LineFragmentLayout {
                            item_ix,
                            kind: LineFragmentKind::Text {
                                font_size: segment_font_size,
                                text: subtext,
                                links,
                                highlights,
                                code_background,
                            },
                            size: glyph_size,
                            source_range: start..end,
                            baseline: baseline,
                        });
                    }
                }
                MeasureItem::Object { .. } => {
                    let object = objects[item_ix].as_ref().unwrap().clone();
                    let metrics = object.metrics;
                    line_ascent = line_ascent.max(metrics.baseline);
                    line_descent = line_descent.max(metrics.size.height - metrics.baseline);
                    line_width += metrics.size.width;
                    line_fragments.push(LineFragmentLayout {
                        item_ix,
                        kind: LineFragmentKind::Object(Box::new(object)),
                        size: metrics.size,
                        source_range: 0..IMAGE_LEN,
                        baseline: metrics.baseline,
                    });
                }
                MeasureItem::Image { vertical_align, .. } => {
                    if line_range.start <= item_start && item_end <= line_range.end {
                        let size = image_sizes[item_ix]
                            .expect("image size should be measured before layout");
                        line_width += size.width;
                        // The distance from the image top to the line's
                        // baseline, which places the image in the line.
                        let baseline = match vertical_align {
                            VerticalAlign::Baseline => size.height,
                            VerticalAlign::Middle => (size.height / 2. + body_baseline
                                - line_height / 2.)
                                .max(Pixels::ZERO),
                            // A short image may end above the baseline.
                            VerticalAlign::TextTop => body_line.ascent.min(body_baseline),
                            // Placed against the line box below.
                            VerticalAlign::Top | VerticalAlign::Bottom => {
                                line_aligned.push((line_fragments.len(), *vertical_align));
                                Pixels::ZERO
                            }
                        };
                        if !matches!(vertical_align, VerticalAlign::Top | VerticalAlign::Bottom) {
                            line_ascent = line_ascent.max(baseline);
                            line_descent = line_descent.max(size.height - baseline);
                        }
                        line_fragments.push(LineFragmentLayout {
                            item_ix,
                            kind: LineFragmentKind::Image,
                            size,
                            source_range: 0..IMAGE_LEN,
                            baseline: baseline,
                        });
                    }
                }
            }
        }

        // As CSS `vertical-align: top` / `bottom`: a taller image grows the
        // line box away from its aligned edge, then each one takes the edge.
        for &(ix, align) in &line_aligned {
            let overflow = line_fragments[ix].size.height - (line_ascent + line_descent);
            if overflow > Pixels::ZERO {
                match align {
                    VerticalAlign::Top => line_descent += overflow,
                    _ => line_ascent += overflow,
                }
            }
        }
        for (ix, align) in line_aligned {
            let fragment = &mut line_fragments[ix];
            fragment.baseline = match align {
                VerticalAlign::Top => line_ascent,
                _ => fragment.size.height - line_descent,
            };
        }

        if line_range.is_empty() {
            empty_lines.push((
                line_range.start,
                Bounds::new(
                    point(Pixels::ZERO, y),
                    size(Pixels::ZERO, line_ascent + line_descent),
                ),
            ));
        }
        lines.push((line_fragments.len(), line_width));
        let mut x = Pixels::ZERO;
        for mut fragment in line_fragments {
            // Give a text run's glyph box equal leading on both sides, as
            // much as the line allows: its glyphs are painted centered in the
            // box, so this keeps them on the line's baseline, and a body run
            // gets exactly the line box. The leading is negative where the
            // glyphs overflow the line, as a plain text line's do.
            let leading = match fragment.kind {
                LineFragmentKind::Text { .. } => (line_ascent - fragment.baseline)
                    .min(line_descent - (fragment.size.height - fragment.baseline))
                    .max(-fragment.size.height / 2.),
                _ => Pixels::ZERO,
            };
            fragment.size.height += leading * 2.;
            fragment.baseline += leading;
            let baseline_shift = match &fragment.kind {
                LineFragmentKind::Text {
                    font_size,
                    highlights,
                    ..
                } => highlights
                    .iter()
                    .find_map(|(_, highlight)| highlight.baseline_shift_em)
                    .map(|em| *font_size * em)
                    .unwrap_or(Pixels::ZERO),
                _ => Pixels::ZERO,
            };
            let origin = point(x, y + line_ascent - fragment.baseline - baseline_shift);
            let selection_bounds = Bounds::new(
                point(x, y),
                size(fragment.size.width, line_ascent + line_descent),
            );
            let positioned = match fragment.kind {
                LineFragmentKind::Object(object) => PositionedFragment::Object {
                    item_ix: fragment.item_ix,
                    origin,
                    object,
                    selection_bounds,
                },
                LineFragmentKind::Text {
                    font_size,
                    text,
                    links,
                    highlights,
                    code_background,
                } => PositionedFragment::Text {
                    item_ix: fragment.item_ix,
                    origin,
                    size: fragment.size,
                    source_range: fragment.source_range,
                    selection_bounds,
                    font_size,
                    text,
                    links,
                    highlights,
                    code_background: code_background
                        .map(|code| code.offset(origin + point(Pixels::ZERO, leading))),
                },
                LineFragmentKind::Image => PositionedFragment::Image {
                    item_ix: fragment.item_ix,
                    origin,
                    size: fragment.size,
                },
            };
            x += fragment.size.width;
            fragments.push(positioned);
        }

        // `line_ranges` counts trailing spaces and measures against whole-line
        // shaped spans (and wrapper budgets for non-opportunity breaks) when
        // fitting a line, so the flow keeps room for them: laid out again at
        // the width it measured, it wraps the same. Spaces that hang past the
        // wrap width take no room.
        let full_width = line_width + trailing_width;
        max_width = max_width
            .max(line_width)
            .max(wrap_width.map_or(full_width, |wrap_width| full_width.min(wrap_width)))
            .max(fit_width);
        y += line_ascent + line_descent;
    }

    // Round up to whole logical pixels (matching GPUI's `TextLayout`), so
    // integer layout snapping (`.floor()` / `.round()`) on a shrink-to-fit
    // container's second layout pass cannot narrow the flow below the width
    // `line_ranges` required and trigger an extra wrap.
    InlineFlowLayout {
        fragments,
        lines,
        empty_lines,
        size: size(max_width.ceil(), y),
        wrap_width,
    }
}

/// The rounded box behind a code span, relative to the fragment: centered on
/// the capital-height body of the text, with the descender room shared
/// between both sides instead of added only below. Takes the background
/// color out of `highlights`, so the text does not paint it a second time
/// at the full line height.
fn code_background(
    shaped_line: &ShapedLine,
    runs: &[TextRun],
    font_size: Pixels,
    highlights: &mut [(Range<usize>, InlineHighlight)],
    fragment_size: Size<Pixels>,
    baseline: Pixels,
    window: &Window,
) -> Option<CodeBox> {
    let cap_height = runs
        .iter()
        .map(|run| {
            let font = window.text_system().resolve_font(&run.font);
            let cap_height = window.text_system().cap_height(font, font_size);
            if cap_height > Pixels::ZERO {
                cap_height
            } else {
                // Not every font states one (`sCapHeight` came with version 2
                // of the `OS/2` table, DejaVu Sans Mono has version 1): the
                // height of capitals in most fonts.
                font_size * 0.7
            }
        })
        .fold(Pixels::ZERO, Pixels::max);
    let vertical_padding = font_size * 0.125 + shaped_line.descent / 2.;
    let color = highlights
        .iter()
        .find_map(|(_, h)| h.style.background_color);
    let mut style = highlights
        .iter()
        .find_map(|(_, h)| h.code_style.clone())
        .unwrap_or_default();
    if style.background.is_none() {
        style.background = color.map(Into::into);
    }
    for (_, highlight) in highlights.iter_mut() {
        highlight.style.background_color = None;
    }
    let insets = code_insets(highlights, font_size, window.rem_size());
    let top = if style.padding.top.is_some() {
        shaped_line.ascent - cap_height + insets.top
    } else {
        vertical_padding
            + style
                .border_widths
                .top
                .map(|width| width.to_pixels(window.rem_size()))
                .unwrap_or_default()
    };
    let bottom = if style.padding.bottom.is_some() {
        shaped_line.descent + insets.bottom
    } else {
        vertical_padding
            + style
                .border_widths
                .bottom
                .map(|width| width.to_pixels(window.rem_size()))
                .unwrap_or_default()
    };
    Some(CodeBox {
        bounds: Bounds::new(
            point(Pixels::ZERO, baseline - cap_height - top),
            size(fragment_size.width, cap_height + top + bottom),
        ),
        style: Arc::new(style),
    })
}

/// A flow's items with what laying their lines out looks up, worked out once
/// per layout: where each item starts, and each text item's ranges. A line
/// finds what is on it by binary search, so it costs what it holds rather
/// than what follows it in the paragraph.
struct FlowItems<'a> {
    items: &'a [MeasureItem],
    /// Where each item starts in the flow, then where the last one ends.
    starts: Vec<usize>,
    /// Each text item's ranges, `None` for an object or an image.
    text_ranges: Vec<Option<TextRanges<'a>>>,
}

impl<'a> FlowItems<'a> {
    fn new(items: &'a [MeasureItem], font_size: Pixels, rem_size: Pixels) -> Self {
        let starts = std::iter::once(0)
            .chain(items.iter().scan(0, |end, item| {
                *end += item.len();
                Some(*end)
            }))
            .collect();
        let text_ranges = items
            .iter()
            .map(|item| match item {
                MeasureItem::Text {
                    text,
                    links,
                    highlights,
                } => Some(TextRanges::new(
                    text, highlights, links, font_size, rem_size,
                )),
                MeasureItem::Object { .. } | MeasureItem::Image { .. } => None,
            })
            .collect();
        Self {
            items,
            starts,
            text_ranges,
        }
    }

    fn len(&self) -> usize {
        self.starts[self.items.len()]
    }

    fn text_ranges(&self, ix: usize) -> &TextRanges<'a> {
        self.text_ranges[ix]
            .as_ref()
            .expect("only a text item has text ranges")
    }

    /// The items `range` overlaps, in order, each with its index and its
    /// range in the flow.
    fn over(
        &self,
        range: &Range<usize>,
    ) -> impl Iterator<Item = (usize, &'a MeasureItem, Range<usize>)> {
        let items = self.items;
        let first = self.starts[1..].partition_point(|end| *end <= range.start);
        let end = range.end;
        (first..items.len())
            .map(move |ix| (ix, &items[ix], self.starts[ix]..self.starts[ix + 1]))
            .take_while(move |(_, _, item)| item.start < end)
            .inspect(|_| count_line_work(1))
    }
}

/// A text item's highlights, links and runs of one font size.
struct TextRanges<'a> {
    highlights: Ranges<'a, InlineHighlight>,
    links: Ranges<'a, LinkMark>,
    /// The runs of one font size (`text_size_ranges`), each shaped on its own.
    sizes: Vec<(Range<usize>, f32)>,
    sizes_sorted: bool,
}

impl<'a> TextRanges<'a> {
    fn new(
        text: &str,
        highlights: &'a [(Range<usize>, InlineHighlight)],
        links: &'a [(Range<usize>, LinkMark)],
        font_size: Pixels,
        rem_size: Pixels,
    ) -> Self {
        let sizes = text_size_ranges(text.len(), highlights, font_size, rem_size);
        Self {
            highlights: Ranges::new(highlights),
            links: Ranges::new(links),
            sizes_sorted: are_sorted(&sizes, |(range, _)| range),
            sizes,
        }
    }

    fn sizes(&self) -> Ranges<'_, f32> {
        Ranges {
            ranges: &self.sizes,
            sorted: self.sizes_sorted,
        }
    }
}

/// Ranges over a text, with whether they are sorted. Highlights and links
/// are built in order without overlapping, so the ones over a line are found
/// by binary search; ranges that are not are all looked at.
struct Ranges<'a, T> {
    ranges: &'a [(Range<usize>, T)],
    sorted: bool,
}

impl<'a, T> Ranges<'a, T> {
    fn new(ranges: &'a [(Range<usize>, T)]) -> Self {
        Self {
            ranges,
            sorted: are_sorted(ranges, |(range, _)| range),
        }
    }

    /// The ranges `range` can overlap, in order.
    fn overlapping(&self, range: Range<usize>) -> &'a [(Range<usize>, T)] {
        let ranges = overlapping(self.ranges, self.sorted, &range, |(range, _)| range);
        count_line_work(ranges.len());
        ranges
    }
}

/// Whether `entries` are in order without overlapping, so that the ones a
/// range overlaps can be found by binary search.
fn are_sorted<T>(entries: &[T], range: impl Fn(&T) -> &Range<usize>) -> bool {
    entries
        .iter()
        .all(|entry| range(entry).start <= range(entry).end)
        && entries
            .windows(2)
            .all(|pair| range(&pair[0]).end <= range(&pair[1]).start)
}

/// The entries of `entries` that `range` can overlap: when they are sorted,
/// the run between those that end before it and those that start after it;
/// otherwise all of them.
fn overlapping<'a, T>(
    entries: &'a [T],
    sorted: bool,
    range: &Range<usize>,
    range_of: impl Fn(&T) -> &Range<usize>,
) -> &'a [T] {
    if !sorted {
        return entries;
    }
    let first = entries.partition_point(|entry| range_of(entry).end <= range.start);
    let len = entries[first..].partition_point(|entry| range_of(entry).start < range.end);
    &entries[first..first + len]
}

/// One wrapped line's flow byte range and the minimum wrap width `line_ranges`
/// needed to keep it from wrapping earlier when re-measured.
struct LineRange {
    range: Range<usize>,
    fit_width: Pixels,
}

/// Splits `flow` into wrapped line ranges along with each line's required
/// `fit_width` so re-measuring the flow at its reported width cannot wrap onto
/// more lines.
fn line_ranges(
    flow: &FlowItems,
    image_sizes: &[Option<Size<Pixels>>],
    objects: &[Option<MeasuredInlineObject>],
    text_style: &TextStyle,
    wrap_width: Option<Pixels>,
    window: &mut Window,
) -> Vec<LineRange> {
    let mut hard_lines = Vec::new();
    let mut line_start = 0;

    for (item, item_start) in flow.items.iter().zip(&flow.starts) {
        if let MeasureItem::Text { text, .. } = item {
            for (newline, _) in text.match_indices('\n') {
                let newline = item_start + newline;
                hard_lines.push(line_start..newline);
                line_start = newline + 1;
            }
        }
    }
    hard_lines.push(line_start..flow.len());

    let Some(wrap_width) = wrap_width else {
        return hard_lines
            .into_iter()
            .map(|range| LineRange {
                range,
                fit_width: Pixels::ZERO,
            })
            .collect();
    };
    let rem_size = window.rem_size();
    let font_size = text_style.font_size.to_pixels(rem_size);
    let mut wrapper = window
        .text_system()
        .line_wrapper(text_style.font(), font_size);
    let mut ranges = Vec::new();

    for hard_line in hard_lines {
        if hard_line.is_empty() {
            ranges.push(LineRange {
                range: hard_line,
                fit_width: Pixels::ZERO,
            });
            continue;
        }
        let mut wrap_fragments = Vec::new();
        for (ix, item, item_range) in flow.over(&hard_line) {
            match item {
                MeasureItem::Text { text, .. } => {
                    let start = hard_line.start.max(item_range.start) - item_range.start;
                    let end = hard_line.end.min(item_range.end) - item_range.start;
                    if start < end {
                        push_text_wrap_fragments(
                            &mut wrap_fragments,
                            text,
                            flow.text_ranges(ix).highlights.overlapping(start..end),
                            start..end,
                            text_style,
                            wrap_width,
                            window,
                        );
                    }
                }
                MeasureItem::Object { .. } => {
                    wrap_fragments.push(WrapLineFragment::element(
                        objects[ix].as_ref().unwrap().metrics.size.width,
                        IMAGE_LEN,
                    ));
                }
                MeasureItem::Image { .. } => {
                    if hard_line.start <= item_range.start && item_range.end <= hard_line.end {
                        wrap_fragments.push(WrapLineFragment::element(
                            image_sizes[ix]
                                .expect("image size should be measured before wrapping")
                                .width,
                            IMAGE_LEN,
                        ));
                    }
                }
            }
        }

        // The wrapper sums per-character widths, which can be narrower than the
        // shaped run (CoreText sets an isolated full-width `，` at half width).
        // Check each line against the shaped spans and re-wrap it tighter when
        // it overflows, so the painted line never exceeds `wrap_width`.
        let spans = shaped_spans(flow, image_sizes, objects, text_style, &hard_line, window);
        let mut fragments = WrapFragments::new(wrap_fragments);
        let mut opportunities = None;
        let mut start = hard_line.start;
        while start < hard_line.end {
            fragments.start_line(start - hard_line.start);
            let mut budget = wrap_width;
            let mut end = fragments.next_wrap(&mut wrapper, budget, start, hard_line.end);
            let mut line_span_width = spans.width(start..end);
            let mut overflow = line_span_width - wrap_width;
            // Shrink the wrapper's budget by the overflow until it breaks earlier,
            // doubling the step while the break stays put. A single glyph wider
            // than the line keeps its line and overflows as before.
            let mut step = overflow;
            while overflow > Pixels::ZERO {
                budget -= step.max(px(0.5));
                if budget <= Pixels::ZERO {
                    break;
                }
                let tighter = fragments.next_wrap(&mut wrapper, budget, start, hard_line.end);
                if tighter < end {
                    end = tighter;
                    line_span_width = spans.width(start..end);
                    overflow = line_span_width - wrap_width;
                    step = overflow;
                } else {
                    step = step * 2.;
                }
            }
            // The wrapper can also break a rest that fits: kerning makes a
            // shaped run narrower than its summed characters. A table column
            // sized to its measured text would drop its last character.
            if end < hard_line.end
                && let Some(width) = spans.fit_width(start..hard_line.end, wrap_width)
            {
                end = hard_line.end;
                line_span_width = width;
            }
            // For the same reason the wrapper can break before a word that
            // fits once shaped, which GPUI's plain text layout keeps on the
            // line. Move the break to the last opportunity whose shaped run
            // fits, so a paragraph wraps the same with or without an object.
            let mut broke_at_opportunity = end == hard_line.end;
            if end < hard_line.end {
                let opportunities =
                    opportunities.get_or_insert_with(|| fragments.break_opportunities());
                let after = opportunities.partition_point(|&ix| hard_line.start + ix <= end);
                for &ix in &opportunities[after..] {
                    let Some(width) = spans.fit_width(start..hard_line.start + ix, wrap_width)
                    else {
                        break;
                    };
                    end = hard_line.start + ix;
                    line_span_width = width;
                }
                broke_at_opportunity = opportunities
                    .binary_search(&(end - hard_line.start))
                    .is_ok();
            }
            // Keep the exact shaped width `line_ranges` checked against
            // `wrap_width` (before hanging punctuation/spaces), avoiding f32
            // subtraction and whole-line-vs-subline shaping drift. When the
            // break is not a `break_opportunities` boundary (e.g. a mid-word
            // break or right after an atomic element), check whether
            // `next_wrap` would break earlier at `line_span_width` (which
            // happens when kerning makes the shaped run narrower than the
            // wrapper's summed characters); if so, keep `budget`.
            let mut fit_width = line_span_width;
            if !broke_at_opportunity
                && fragments.next_wrap(&mut wrapper, line_span_width, start, hard_line.end) < end
            {
                fit_width = fit_width.max(budget);
            }
            fit_width = fit_width.min(wrap_width);
            if end > start && end < hard_line.end {
                end += hanging_len(flow, &fragments, hard_line.start, end, hard_line.end);
            }
            ranges.push(LineRange {
                range: start..end,
                fit_width,
            });
            start = end;
        }
    }

    ranges
}

fn hanging_len(
    flow: &FlowItems,
    fragments: &WrapFragments<'_>,
    hard_line_start: usize,
    ix: usize,
    end: usize,
) -> usize {
    let Some((_, MeasureItem::Text { .. }, item)) = flow.over(&(ix..end)).next() else {
        return 0;
    };
    if ix == item.start {
        return 0;
    }
    // The wrapper may report a boundary inside a multi-byte character
    // (#4306); nothing can hang there, so keep the break as it is.
    let Some(rest) = fragments.text_at(ix - hard_line_start) else {
        return 0;
    };
    let rest_len = end.min(item.end).saturating_sub(ix);
    let Some(rest) = rest.get(..rest.len().min(rest_len)) else {
        return 0;
    };
    let marks: usize = rest
        .chars()
        .take(2)
        .take_while(|c| {
            matches!(
                c,
                '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\u{201D}' | '\u{2019}'
            )
        })
        .map(char::len_utf8)
        .sum();
    let after = &rest[marks..];
    if after.starts_with(|c: char| !c.is_whitespace()) {
        return 0;
    }
    marks + after.len() - after.trim_start_matches(' ').len()
}

/// How far past its start the first line of a hard line hands the wrapper
/// fragments.
const FIRST_WRAP_REACH: usize = 256;
/// The least a line hands the wrapper past its start.
const MIN_WRAP_REACH: usize = 32;

/// A hard line's wrap fragments, handed to the line wrapper a line at a time.
///
/// The wrapper copies everything it is handed before it looks for a break.
/// Each line hands it the fragments from where the line starts up to a cut a
/// little past where the line can end, and a longer stretch only when it
/// finds no break in that one, so a line costs about its own length.
struct WrapFragments<'a> {
    fragments: Vec<WrapLineFragment<'a>>,
    /// Where the hard line can be cut without moving a break before the cut,
    /// as offsets in it: after a space that follows an ASCII letter or digit,
    /// and between two CJK ideographs. Neither a line break opportunity nor a
    /// grapheme boundary before such a cut depends on the text after it.
    cuts: Vec<usize>,
    len: usize,
    /// Where the current line starts in the hard line.
    line_start: usize,
    /// How far past its start the current line hands the wrapper fragments
    /// at first: twice the previous line, which it is usually close to.
    reach: usize,
    /// The fragment the current line starts in, trimmed to start there, and
    /// where that fragment starts in the hard line.
    ix: usize,
    ix_start: usize,
    /// The fragments last handed to the wrapper, kept for their allocation.
    input: Vec<WrapLineFragment<'a>>,
    /// The text fragment at `ix` before a line start trimmed it.
    untrimmed: Option<&'a str>,
}

impl<'a> WrapFragments<'a> {
    fn new(fragments: Vec<WrapLineFragment<'a>>) -> Self {
        let mut cuts = Vec::new();
        let mut len = 0;
        for fragment in &fragments {
            if let WrapLineFragment::Text { text } = fragment {
                let mut previous = None;
                for (ix, c) in text.char_indices() {
                    if previous.is_some_and(|previous| is_wrap_cut(previous, c)) {
                        cuts.push(len + ix + c.len_utf8());
                    }
                    previous = Some(c);
                }
            }
            len += fragment_len(fragment);
        }
        Self {
            fragments,
            cuts,
            len,
            line_start: 0,
            reach: FIRST_WRAP_REACH,
            ix: 0,
            ix_start: 0,
            input: Vec::new(),
            untrimmed: None,
        }
    }

    /// Returns the remaining text slice starting at `offset` (an offset in the
    /// hard line at or after the current line start) if `offset` lies inside a
    /// text wrap fragment. Returns `None` when `offset` falls on or inside an
    /// atomic element fragment (such as an inline-code span or image), so
    /// `hanging_len` never splits an element or desynchronizes `ix_start`.
    fn text_at(&self, offset: usize) -> Option<&'a str> {
        let mut frag_start = self.ix_start;
        for fragment in &self.fragments[self.ix..] {
            let len = fragment_len(fragment);
            if frag_start + len > offset {
                return match *fragment {
                    WrapLineFragment::Text { text } => text.get(offset.checked_sub(frag_start)?..),
                    WrapLineFragment::Element { .. } => None,
                };
            }
            frag_start += len;
        }
        None
    }

    /// Starts the next line at `start`, an offset in the hard line. Lines
    /// start in order, so the fragments before it are not looked at again.
    fn start_line(&mut self, start: usize) {
        if start > self.line_start {
            self.reach = (2 * (start - self.line_start)).max(MIN_WRAP_REACH);
            self.line_start = start;
        }
        while let Some(fragment) = self.fragments.get(self.ix) {
            let len = fragment_len(fragment);
            if self.ix_start + len > start {
                break;
            }
            self.ix_start += len;
            if let Some(text) = self.untrimmed.take() {
                self.fragments[self.ix] = WrapLineFragment::text(text);
            }
            self.ix += 1;
        }
        // Wrap boundaries fall on character or element starts, so a text
        // fragment is split on a char boundary.
        if let Some(&WrapLineFragment::Text { text }) = self.fragments.get(self.ix)
            && start > self.ix_start
        {
            self.untrimmed.get_or_insert(text);
            self.fragments[self.ix] = WrapLineFragment::text(&text[start - self.ix_start..]);
            self.ix_start = start;
        }
    }

    /// The line break opportunities inside the hard line, as offsets in it,
    /// found over the text the wrapper sees: an element counts as letters,
    /// which keep it attached to the words next to it.
    fn break_opportunities(&self) -> Vec<usize> {
        let mut text = String::with_capacity(self.len);
        for (ix, fragment) in self.fragments.iter().enumerate() {
            match *fragment {
                WrapLineFragment::Text { text: fragment } => {
                    text.push_str(self.untrimmed.filter(|_| ix == self.ix).unwrap_or(fragment))
                }
                WrapLineFragment::Element { len_utf8, .. } => {
                    text.extend(std::iter::repeat_n('a', len_utf8));
                }
            }
        }
        let ends: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(ix, grapheme)| ix + grapheme.len())
            .collect();
        unicode_linebreak::linebreaks(&text)
            .map(|(ix, _)| ix)
            .filter(|&ix| ix < text.len() && ends.binary_search(&ix).is_ok())
            .collect()
    }

    /// Where the current line, which starts at flow offset `start`, wraps at
    /// `wrap_width`; `end` when the rest of the hard line fits.
    fn next_wrap(
        &mut self,
        wrapper: &mut gpui::LineWrapperHandle,
        wrap_width: Pixels,
        start: usize,
        end: usize,
    ) -> usize {
        let mut reach = self.reach;
        loop {
            let cut = self
                .cuts
                .get(
                    self.cuts
                        .partition_point(|cut| *cut < self.line_start + reach),
                )
                .copied()
                .filter(|cut| *cut < self.len);
            self.input.clear();
            let mut offset = self.ix_start;
            for fragment in &self.fragments[self.ix..] {
                if cut.is_some_and(|cut| offset >= cut) {
                    break;
                }
                let len = fragment_len(fragment);
                self.input.push(match *fragment {
                    WrapLineFragment::Text { text } => WrapLineFragment::text(
                        cut.filter(|cut| offset + len > *cut)
                            .map_or(text, |cut| &text[..cut - offset]),
                    ),
                    WrapLineFragment::Element { width, len_utf8 } => {
                        WrapLineFragment::element(width, len_utf8)
                    }
                });
                offset += len;
            }
            count_line_work(self.input.len());
            if let Some(boundary) = wrapper
                .wrap_line(&self.input, wrap_width, gpui::IndentAdjustment::SameIndent)
                .next()
            {
                return (start + boundary.ix).min(end);
            }
            if cut.is_none() {
                return end;
            }
            reach *= 2;
        }
    }
}

/// Whether the wrapper can be handed text that ends in `previous` and `last`
/// and break before them where it would given the text that follows: the
/// line breaking and grapheme rules decide every boundary up to `last`
/// without looking past it.
fn is_wrap_cut(previous: char, last: char) -> bool {
    let is_ideograph = |c: char| ('\u{4E00}'..='\u{9FFF}').contains(&c);
    (previous.is_ascii_alphanumeric() && last == ' ')
        || (is_ideograph(previous) && is_ideograph(last))
}

fn fragment_len(fragment: &WrapLineFragment) -> usize {
    match fragment {
        WrapLineFragment::Text { text } => text.len(),
        WrapLineFragment::Element { len_utf8, .. } => *len_utf8,
    }
}

/// One run of a hard line as the renderer lays it out: text shaped once in
/// context, or an object / image of fixed width. Ranges are flow offsets.
enum ShapedSpan {
    Text {
        range: Range<usize>,
        line: Box<ShapedLine>,
        padding: Pixels,
        /// Each glyph's byte index and x, when the glyphs are in byte order,
        /// to find an index's x by binary search: `ShapedLine::x_for_index`
        /// scans the glyphs from the first.
        glyphs: Option<Vec<(usize, Pixels)>>,
    },
    Fixed {
        range: Range<usize>,
        width: Pixels,
    },
}

fn shaped_spans(
    flow: &FlowItems,
    image_sizes: &[Option<Size<Pixels>>],
    objects: &[Option<MeasuredInlineObject>],
    text_style: &TextStyle,
    hard_line: &Range<usize>,
    window: &mut Window,
) -> ShapedSpans {
    let font_size = text_style.font_size.to_pixels(window.rem_size());
    let mut spans = Vec::new();
    for (ix, item, item_range) in flow.over(hard_line) {
        let (item_start, item_end) = (item_range.start, item_range.end);
        match item {
            MeasureItem::Text { text, .. } => {
                let ranges = flow.text_ranges(ix);
                let local_start = hard_line.start.max(item_start) - item_start;
                let local_end = hard_line.end.min(item_end) - item_start;
                for (segment, scale) in ranges.sizes().overlapping(local_start..local_end) {
                    let start = local_start.max(segment.start);
                    let end = local_end.min(segment.end);
                    if start >= end {
                        continue;
                    }
                    let highlights = slice_ranges(
                        ranges.highlights.overlapping(start..end),
                        start,
                        end,
                        |range, style| (range, style.clone()),
                    );
                    let runs = text_runs(end - start, text_style, &highlights);
                    let line = shape_line(
                        SharedString::from(text[start..end].to_string()),
                        font_size * *scale,
                        &runs,
                        window,
                    );
                    let insets = code_insets(&highlights, font_size * *scale, window.rem_size());
                    spans.push(ShapedSpan::text(
                        item_start + start..item_start + end,
                        line,
                        insets.left + insets.right,
                    ));
                }
            }
            MeasureItem::Object { .. } => spans.push(ShapedSpan::Fixed {
                range: item_range,
                width: objects[ix].as_ref().unwrap().metrics.size.width,
            }),
            MeasureItem::Image { .. } => {
                if let Some(size) = image_sizes[ix] {
                    spans.push(ShapedSpan::Fixed {
                        range: item_range,
                        width: size.width,
                    });
                }
            }
        }
    }
    ShapedSpans::new(spans)
}

impl ShapedSpan {
    fn text(range: Range<usize>, line: ShapedLine, padding: Pixels) -> Self {
        let glyphs = line
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|glyph| (glyph.index, glyph.position.x))
            .collect::<Vec<_>>();
        Self::Text {
            range,
            line: Box::new(line),
            padding,
            glyphs: glyphs
                .is_sorted_by_key(|(index, _)| *index)
                .then_some(glyphs),
        }
    }

    fn range(&self) -> &Range<usize> {
        match self {
            Self::Text { range, .. } | Self::Fixed { range, .. } => range,
        }
    }

    /// The width the span adds to `range`: the advance of its glyphs in it
    /// plus its padding, or its fixed width when `range` covers it.
    fn width_in(&self, range: &Range<usize>) -> Pixels {
        match self {
            Self::Text {
                range: span_range,
                line,
                padding,
                glyphs,
            } => {
                let start = range.start.max(span_range.start);
                let end = range.end.min(span_range.end);
                if start >= end {
                    return Pixels::ZERO;
                }
                let x_for_index = |index: usize| match glyphs {
                    Some(glyphs) => glyphs
                        .get(glyphs.partition_point(|(glyph, _)| *glyph < index))
                        .map_or(line.width(), |(_, x)| *x),
                    None => line.x_for_index(index),
                };
                x_for_index(end - span_range.start) - x_for_index(start - span_range.start)
                    + *padding
            }
            Self::Fixed {
                range: span_range,
                width,
            } => {
                if range.start <= span_range.start && span_range.end <= range.end {
                    *width
                } else {
                    Pixels::ZERO
                }
            }
        }
    }

    /// Whether the width the span adds to a range is never negative.
    fn is_nonnegative(&self) -> bool {
        match self {
            Self::Text {
                line,
                padding,
                glyphs,
                ..
            } => {
                *padding >= Pixels::ZERO
                    && glyphs.as_ref().is_some_and(|glyphs| {
                        glyphs.is_sorted_by(|(_, x), (_, next)| x <= next)
                            && glyphs.last().is_none_or(|(_, x)| *x <= line.width())
                    })
            }
            Self::Fixed { width, .. } => *width >= Pixels::ZERO,
        }
    }
}

/// A hard line's shaped spans, measured over a line from the spans it
/// overlaps instead of every span in the hard line.
struct ShapedSpans {
    spans: Vec<ShapedSpan>,
    /// Whether the spans are in order without overlapping, as they are built.
    sorted: bool,
    /// Whether no span adds a negative width, so that a sum past a width
    /// cannot come back under it.
    nonnegative: bool,
}

impl ShapedSpans {
    fn new(spans: Vec<ShapedSpan>) -> Self {
        Self {
            sorted: are_sorted(&spans, ShapedSpan::range),
            nonnegative: spans.iter().all(ShapedSpan::is_nonnegative),
            spans,
        }
    }

    /// Painted width of `range`: in-context glyph advances of the shaped
    /// spans it covers, plus the fixed spans that lie inside it.
    fn width(&self, range: Range<usize>) -> Pixels {
        let spans = overlapping(&self.spans, self.sorted, &range, ShapedSpan::range);
        count_line_work(spans.len());
        spans.iter().map(|span| span.width_in(&range)).sum()
    }

    /// Returns `Some(self.width(range))` when `range` fits in `width`,
    /// stopping early as soon as a nonnegative prefix exceeds `width`.
    fn fit_width(&self, range: Range<usize>, width: Pixels) -> Option<Pixels> {
        let mut sum = Pixels::ZERO;
        for span in overlapping(&self.spans, self.sorted, &range, ShapedSpan::range) {
            count_line_work(1);
            sum += span.width_in(&range);
            if self.nonnegative && sum > width {
                return None;
            }
        }
        (sum <= width).then_some(sum)
    }
}

/// Appends the wrap fragments for `range` of `text`. The line wrapper
/// measures text fragments in the body font, so a span whose highlight sets
/// another family is shaped with the same run the renderer uses and enters
/// the wrapper as measured elements. Oversized spans retain word boundaries;
/// oversized words can break at grapheme boundaries without splitting Unicode.
fn push_text_wrap_fragments<'a>(
    fragments: &mut Vec<WrapLineFragment<'a>>,
    text: &'a str,
    highlights: &[(Range<usize>, InlineHighlight)],
    range: Range<usize>,
    text_style: &TextStyle,
    wrap_width: Pixels,
    window: &mut Window,
) {
    let font_size = text_style.font_size.to_pixels(window.rem_size());
    let mut cursor = range.start;
    for (highlight_range, highlight) in highlights {
        if highlight.font_family.is_none() {
            continue;
        }
        let start = highlight_range.start.max(cursor);
        let end = highlight_range.end.min(range.end);
        if start >= end {
            continue;
        }
        if cursor < start {
            fragments.push(WrapLineFragment::text(&text[cursor..start]));
        }
        let span = &text[start..end];
        let rem_size = window.rem_size();
        let measured_font_size = highlight.font_size(font_size, rem_size);
        let measure = |text: &str| {
            let runs = text_runs(
                text.len(),
                text_style,
                &[(0..text.len(), highlight.clone())],
            );
            window
                .text_system()
                .layout_line(text, measured_font_size, &runs, None)
                .width
        };
        let insets = highlight.code_insets(measured_font_size, rem_size);
        let padding = insets.left + insets.right;
        let width = measure(span) + padding;
        if width <= wrap_width {
            fragments.push(WrapLineFragment::element(width, span.len()));
        } else {
            // The insets wrap each line of the span, not each piece of it, so
            // the pieces go in without them and `line_ranges` shrinks a line
            // that comes out too wide once its insets are added.
            for word in span.split_word_bounds() {
                let width = measure(word);
                if width + padding <= wrap_width {
                    fragments.push(WrapLineFragment::element(width, word.len()));
                } else {
                    for grapheme in word.graphemes(true) {
                        fragments
                            .push(WrapLineFragment::element(measure(grapheme), grapheme.len()));
                    }
                }
            }
        }
        cursor = end;
    }
    if cursor < range.end {
        fragments.push(WrapLineFragment::text(&text[cursor..range.end]));
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_image_size(
    ix: usize,
    source: &ImageSource,
    alt: &str,
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    text_style: &TextStyle,
    line_height: Pixels,
    rem_size: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> Option<Size<Pixels>> {
    if width.is_some() && height.is_some() {
        return None;
    }
    match intrinsic_image_size(ix, source, width, height, window, cx) {
        // Like a browser, an image that cannot be had and has no size of its
        // own takes the room of its broken image icon and alt text.
        IntrinsicImage::Failed if width.is_none() && height.is_none() => Some(broken_image_size(
            alt,
            text_style,
            line_height,
            rem_size,
            window,
        )),
        IntrinsicImage::Loaded(size) => Some(size),
        IntrinsicImage::Pending | IntrinsicImage::Failed => None,
    }
}

/// What an image's loader has for it so far.
#[derive(Debug, Clone, Copy, PartialEq)]
enum IntrinsicImage {
    Loaded(Size<Pixels>),
    Pending,
    Failed,
}

fn intrinsic_image_size(
    ix: usize,
    source: &ImageSource,
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    window: &mut Window,
    cx: &mut App,
) -> IntrinsicImage {
    // GPUI only tells an element its image failed by laying out its
    // fallback, so the fallback records it.
    let failed = Rc::new(Cell::new(false));
    let mut element = img(source.clone())
        .id(ix)
        .object_fit(ObjectFit::Contain)
        .max_w(relative(1.))
        .when_some(width, |this, width| this.w(width))
        .when_some(height, |this, height| this.h(height))
        .with_fallback({
            let failed = failed.clone();
            move || {
                failed.set(true);
                gpui::Empty.into_any_element()
            }
        })
        .into_any_element();
    let measured_size = element.layout_as_root(AvailableSpace::min_size(), window, cx);

    if failed.get() {
        IntrinsicImage::Failed
    } else if measured_size.width <= Pixels::ZERO || measured_size.height <= Pixels::ZERO {
        IntrinsicImage::Pending
    } else {
        IntrinsicImage::Loaded(measured_size)
    }
}

/// The side of the broken image icon and the gap after it, at `font_size`.
fn broken_image_metrics(font_size: Pixels) -> (Pixels, Pixels) {
    (font_size.max(px(1.)), font_size * 0.25)
}

/// The room a broken image takes in a line: its icon, then its alt text in
/// the flow's typography, one line high.
pub(super) fn broken_image_size(
    alt: &str,
    text_style: &TextStyle,
    line_height: Pixels,
    rem_size: Pixels,
    window: &mut Window,
) -> Size<Pixels> {
    let font_size = text_style.font_size.to_pixels(rem_size);
    let (icon, gap) = broken_image_metrics(font_size);
    let mut width = icon;
    if !alt.is_empty() {
        let alt = SharedString::from(alt.to_string());
        let run = text_style.to_run(alt.len());
        width += gap + shape_line(alt, font_size, &[run], window).width;
    }
    size(width.ceil(), line_height.max(icon))
}

/// What an image that cannot be loaded shows in its place: a broken image
/// icon and its alt text, like a browser.
fn broken_image(alt: SharedString, text_style: &TextStyle, rem_size: Pixels) -> AnyElement {
    let color = text_style.color;
    let mut style = text_style.clone();
    style.white_space = WhiteSpace::Nowrap;
    let (icon, gap) = broken_image_metrics(style.font_size.to_pixels(rem_size));
    let mut element = div()
        .size_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(gap)
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| paint_broken_image_icon(bounds, color, window),
            )
            .flex_none()
            .size(icon),
        )
        .when(!alt.is_empty(), |this| {
            this.child(div().flex_none().child(alt))
        });
    element.style().text = style.subtract(&Default::default());
    element.into_any_element()
}

/// A picture frame crossed out, in `color`, filling the square `bounds`.
fn paint_broken_image_icon(bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let side = bounds.size.width.min(bounds.size.height);
    let stroke = (side / 12.).max(px(1.));
    let inset = side * 0.125;
    let at = |x: f32, y: f32| {
        point(
            bounds.origin.x + inset + (side - inset * 2.) * x,
            bounds.origin.y + inset + (side - inset * 2.) * y,
        )
    };
    let mut builder = PathBuilder::stroke(stroke);
    builder.add_polygon(&[at(0., 0.), at(1., 0.), at(1., 1.), at(0., 1.)], true);
    // The landscape inside the frame.
    builder.add_polygon(
        &[at(0., 0.8), at(0.35, 0.45), at(0.6, 0.7), at(1., 0.4)],
        false,
    );
    builder.move_to(at(-0.1, -0.1));
    builder.line_to(at(1.1, 1.1));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color.opacity(0.75));
    }
}

fn image_size(
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    intrinsic_size: Option<Size<Pixels>>,
    line_height: Pixels,
    rem_size: Pixels,
) -> Size<Pixels> {
    let base_size = AbsoluteLength::Pixels(line_height);
    match (width, height) {
        (Some(width), Some(height)) => size(
            width.to_pixels(base_size, rem_size),
            height.to_pixels(base_size, rem_size),
        ),
        (Some(width), None) => {
            let width = width.to_pixels(base_size, rem_size);
            let height = intrinsic_size
                .and_then(|intrinsic_size| {
                    (intrinsic_size.width > Pixels::ZERO && intrinsic_size.height > Pixels::ZERO)
                        .then(|| width * (intrinsic_size.height / intrinsic_size.width))
                })
                .unwrap_or(line_height);
            size(width, height)
        }
        (None, Some(height)) => {
            let height = height.to_pixels(base_size, rem_size);
            let width = intrinsic_size
                .and_then(|intrinsic_size| {
                    (intrinsic_size.width > Pixels::ZERO && intrinsic_size.height > Pixels::ZERO)
                        .then(|| height * (intrinsic_size.width / intrinsic_size.height))
                })
                .unwrap_or(height);
            size(width, height)
        }
        (None, None) => intrinsic_size.unwrap_or_else(|| inline_image_size_for_line(line_height)),
    }
}

/// The size an inline image without explicit dimensions holds while it has
/// not loaded: a compact square at three quarters of the line height, so the
/// line keeps its height until the image's own size is known.
fn inline_image_size_for_line(line_height: Pixels) -> Size<Pixels> {
    let side = (line_height * 0.75).max(px(1.));
    size(side, side)
}

fn shape_line(
    text: SharedString,
    font_size: Pixels,
    runs: &[TextRun],
    window: &mut Window,
) -> ShapedLine {
    window.text_system().shape_line(text, font_size, runs, None)
}

/// The line height GPUI's text layout gives a plain line in `text_style`.
/// Unlike `Window::line_height`, it is not first rounded to a whole logical
/// pixel, which would make a flow line taller than a plain one.
fn plain_line_height(text_style: &TextStyle, rem_size: Pixels, window: &Window) -> Pixels {
    window.pixel_snap(
        text_style
            .line_height
            .to_pixels(text_style.font_size, rem_size),
    )
}

/// Returns where GPUI text painting puts the baseline of `shaped_line` in a
/// box `line_height` tall: centered, even when the glyphs overflow the box.
/// `ShapedLine::descent` is positive; do not substitute the signed
/// `FontMetrics::descent` exposed by `TextSystem::baseline_offset` here.
fn centered_baseline(shaped_line: &ShapedLine, line_height: Pixels) -> Pixels {
    (line_height - shaped_line.ascent - shaped_line.descent) / 2. + shaped_line.ascent
}

pub(super) fn slice_ranges<T, U>(
    ranges: &[(Range<usize>, T)],
    start: usize,
    end: usize,
    map: impl Fn(Range<usize>, &T) -> U,
) -> Vec<U> {
    ranges
        .iter()
        .filter_map(|(range, value)| {
            let clipped_start = range.start.max(start);
            let clipped_end = range.end.min(end);
            (clipped_start < clipped_end)
                .then(|| map((clipped_start - start)..(clipped_end - start), value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn hanging_len_ignores_a_break_inside_a_character() {
        let items = [MeasureItem::Text {
            text: "abc与def".into(),
            links: Arc::from([]),
            highlights: Arc::from([]),
        }];
        let flow = FlowItems::new(&items, gpui::px(16.), gpui::px(16.));
        let fragments = WrapFragments::new(vec![WrapLineFragment::text("abc与def")]);
        // '与' covers bytes 3..6.
        assert_eq!(super::hanging_len(&flow, &fragments, 0, 4, 9), 0);
        assert_eq!(super::hanging_len(&flow, &fragments, 0, 6, 9), 0);
    }

    use super::*;
    use gpui::SharedUri;

    mod frames {
        use super::super::{FLOW_LAYOUTS, FLOW_MEASURES};
        use crate::text::{TextView, TextViewState};
        use gpui::{
            AnyElement, AppContext as _, AvailableSpace, Bounds, Context, Entity, IntoElement,
            ParentElement as _, Pixels, Render, Styled as _, TestAppContext, VisualTestContext,
            Window, canvas, div, px, size,
        };

        struct Answer {
            state: Entity<TextViewState>,
            width: Pixels,
        }

        impl Render for Answer {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(self.width).child(TextView::new(&self.state))
            }
        }

        /// The same answer in a bubble per width, each shrinking to its text,
        /// as a chat lays out a reply. Two bubbles share the flow's layouts:
        /// nothing between them carries an id.
        struct Bubbles {
            state: Entity<TextViewState>,
            widths: Vec<Pixels>,
        }

        impl Render for Bubbles {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .size_full()
                    .children(self.widths.iter().map(|width| {
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .max_w(*width)
                            .child(TextView::new(&self.state))
                    }))
            }
        }

        /// Wraps in a 300px bubble, and its longest line is narrower than
        /// the bubble, so the bubble shrinks to it.
        const BUBBLE_ANSWER: &str = "Call `foo` now, then **bold** the result and pass \
            it to `bar` before the next frame lays the answer out once more.";

        fn draw(cx: &mut VisualTestContext) {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        fn layouts() -> usize {
            FLOW_LAYOUTS.with(|layouts| layouts.get())
        }

        fn measures() -> usize {
            FLOW_MEASURES.with(|measures| measures.get())
        }

        fn painted_rows(
            state: &Entity<TextViewState>,
            cx: &mut VisualTestContext,
        ) -> Vec<Bounds<Pixels>> {
            state.read_with(cx, |state, _| state.selection_adapter.text_bounds())
        }

        /// GPUI lays a box out again when anything in it has to be measured,
        /// so one flow that asks for it costs the whole document its layout.
        #[gpui::test]
        fn an_unchanged_flow_is_not_measured_again(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let state = cx.new(|cx| TextViewState::markdown(BUBBLE_ANSWER, cx));
            let (_, cx) = cx.add_window_view(|_, _| Bubbles {
                state: state.clone(),
                widths: vec![px(300.)],
            });
            cx.run_until_parked();
            draw(cx);
            let after_first_frame = measures();
            let rows = painted_rows(&state, cx);
            assert!(rows.len() > 3, "the answer wraps");

            for _ in 0..3 {
                draw(cx);
                assert_eq!(painted_rows(&state, cx), rows);
            }

            assert_eq!(
                measures(),
                after_first_frame,
                "a frame that changes nothing"
            );
        }

        /// A streamed chunk changes the last paragraph only. GPUI Fast does not
        /// compare keys: it asks each flow again for the sizes it gave before.
        #[cfg(not(feature = "gpui-fast"))]
        #[gpui::test]
        fn an_appended_chunk_measures_only_its_own_flow(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let measured = [1, 40].map(|paragraphs| {
                let source = "Call `foo` now.\n\n".repeat(paragraphs) + "Then `bar`";
                let (answer, cx) = cx.add_window_view(|_, cx| Answer {
                    state: cx.new(|cx| TextViewState::markdown(&source, cx)),
                    width: px(300.),
                });
                let mut append = || {
                    let before = measures();
                    answer.update(cx, |answer, cx| {
                        answer
                            .state
                            .update(cx, |state, cx| state.push_str(" and `baz`", cx))
                    });
                    cx.run_until_parked();
                    measures() - before
                };
                append();
                append()
            });
            assert!(measured[0] > 0, "the changed flow is measured");
            assert_eq!(measured[0], measured[1]);
        }

        /// Such an image takes its width from the wrap width, which can change
        /// while the size of the flow does not. GPUI Fast can keep a whole view.
        #[cfg(not(feature = "gpui-fast"))]
        #[gpui::test]
        fn a_flow_with_an_image_in_percent_is_measured_every_frame(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let measured = ["40", "40%"].map(|width| {
                let source = format!("Call `foo` <img src=\"a.png\" width=\"{width}\"> now.");
                let (_, cx) = cx.add_window_view(|_, cx| Answer {
                    state: cx.new(|cx| TextViewState::markdown(&source, cx)),
                    width: px(300.),
                });
                cx.run_until_parked();
                draw(cx);
                let before = measures();
                draw(cx);
                measures() - before
            });
            assert_eq!(measured[0], 0);
            assert!(measured[1] > 0);
        }

        /// The layouts of a twin a pixel or two wider fit as well, but place an
        /// image sized in percent by the width of the twin.
        #[gpui::test]
        fn a_flow_places_its_image_by_its_own_width_beside_a_twin(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let source = "Some `code` and <img src=\"a.png\" width=\"40%\" height=\"20\"> then \
                more words that wrap around, and `more code` at the end of it.";
            let state = cx.new(|cx| TextViewState::markdown(source, cx));
            let (bubbles, cx) = cx.add_window_view(|_, _| Bubbles {
                state: state.clone(),
                widths: vec![px(300.)],
            });
            let mut rows_at = |widths: Vec<Pixels>| {
                bubbles.update(cx, |bubbles, cx| {
                    bubbles.widths = widths;
                    cx.notify();
                });
                draw(cx);
                let rows = painted_rows(&state, cx);
                let left = rows[0].left();
                rows.iter()
                    .map(|row| (row.top(), (row.left() - left).round()))
                    .collect::<Vec<_>>()
            };
            for width in 200..340 {
                let width = px(width as f32);
                let alone = rows_at(vec![width]);
                for wider in [px(0.5), px(1.5)] {
                    let beside = rows_at(vec![width + wider, width]);
                    assert_eq!(beside, alone, "at {width:?}, beside one {wider:?} wider");
                }
            }
        }

        /// The layouts the two bubbles share hold only the widths used last,
        /// so those of a bubble that is not measured again drop out.
        #[gpui::test]
        fn a_flow_keeps_its_rows_while_its_twin_is_resized(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let state = cx.new(|cx| TextViewState::markdown(BUBBLE_ANSWER, cx));
            let (bubbles, cx) = cx.add_window_view(|_, _| Bubbles {
                state: state.clone(),
                widths: vec![px(300.)],
            });
            // The view keeps the rows of the bubble painted last.
            let rows = |cx: &mut VisualTestContext| {
                draw(cx);
                let rows = painted_rows(&state, cx);
                let left = rows[0].left();
                rows.iter()
                    .map(|row| {
                        (
                            row.top(),
                            (row.left() - left).round(),
                            row.size.width.round(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            cx.run_until_parked();
            let alone = rows(cx);

            for step in 0..20 {
                bubbles.update(cx, |bubbles, cx| {
                    bubbles.widths = vec![px(100. + step as f32 * 5.), px(300.)];
                    cx.notify();
                });
                assert_eq!(rows(cx), alone, "at step {step}");
            }
        }

        /// A list measures its rows before it paints them, possibly a frame
        /// earlier.
        struct MeasuredFirst {
            state: Entity<TextViewState>,
            paint: bool,
        }

        impl Render for MeasuredFirst {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (state, paint) = (self.state.clone(), self.paint);
                canvas(
                    move |bounds, window, cx| {
                        let mut row = div()
                            .w(px(300.))
                            .child(TextView::new(&state))
                            .into_any_element();
                        let space = size(
                            AvailableSpace::Definite(px(300.)),
                            AvailableSpace::MinContent,
                        );
                        row.layout_as_root(space, window, cx);
                        paint.then(|| {
                            row.prepaint_at(bounds.origin, window, cx);
                            row
                        })
                    },
                    |_, row: Option<AnyElement>, window, cx| {
                        if let Some(mut row) = row {
                            row.paint(window, cx);
                        }
                    },
                )
                .size_full()
            }
        }

        #[gpui::test]
        fn a_flow_measured_in_an_earlier_frame_paints_its_rows(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let state = cx.new(|cx| TextViewState::markdown(BUBBLE_ANSWER, cx));
            let (root, cx) = cx.add_window_view(|_, _| MeasuredFirst {
                state: state.clone(),
                paint: false,
            });
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert!(painted_rows(&state, cx).is_empty());
            let before = measures();

            root.update(cx, |root, cx| {
                root.paint = true;
                cx.notify();
            });
            cx.run_until_parked();

            assert!(
                cfg!(feature = "gpui-fast") || measures() == before,
                "the size is known already"
            );
            assert!(painted_rows(&state, cx).len() > 3, "every row is painted");
        }

        /// Scrolling redraws every visible paragraph each frame; a flow whose
        /// text, style and width are unchanged has nothing to wrap or shape.
        #[gpui::test]
        fn an_unchanged_flow_is_not_laid_out_again(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let (_, cx) = cx.add_window_view(|_, cx| Answer {
                state: cx.new(|cx| TextViewState::markdown("Call `foo` now.", cx)),
                width: px(300.),
            });
            cx.run_until_parked();
            draw(cx);
            let after_first_frame = layouts();
            assert!(after_first_frame >= 1, "the first frame lays the flow out");

            for _ in 0..3 {
                draw(cx);
            }

            assert_eq!(layouts(), after_first_frame, "a frame that changes nothing");
        }

        fn assert_bubbles_are_not_laid_out_again(widths: Vec<Pixels>, cx: &mut TestAppContext) {
            cx.update(crate::init);
            let (_, cx) = cx.add_window_view(|_, cx| Bubbles {
                state: cx.new(|cx| TextViewState::markdown(BUBBLE_ANSWER, cx)),
                widths,
            });
            cx.run_until_parked();
            draw(cx);
            let after_first_frame = layouts();

            for _ in 0..3 {
                draw(cx);
            }

            assert_eq!(layouts(), after_first_frame, "a frame that changes nothing");
        }

        /// A bubble that shrinks to its text has taffy measure the flow at
        /// four widths a frame: unconstrained, at its max-content width, at
        /// the bubble's width, and at the width it shrinks to.
        #[gpui::test]
        fn a_flow_that_shrinks_to_its_text_is_not_laid_out_again(cx: &mut TestAppContext) {
            assert_bubbles_are_not_laid_out_again(vec![px(300.)], cx);
        }

        /// The second bubble shares the first two widths and adds two more.
        #[gpui::test]
        fn a_flow_shown_twice_is_not_laid_out_again(cx: &mut TestAppContext) {
            assert_bubbles_are_not_laid_out_again(vec![px(300.), px(220.)], cx);
        }

        #[gpui::test]
        fn a_flow_is_laid_out_again_at_another_width(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let (answer, cx) = cx.add_window_view(|_, cx| Answer {
                state: cx.new(|cx| TextViewState::markdown("Call `foo` now.", cx)),
                width: px(300.),
            });
            cx.run_until_parked();
            draw(cx);
            let before = layouts();

            answer.update(cx, |answer, cx| {
                answer.width = px(120.);
                cx.notify();
            });
            draw(cx);

            assert!(layouts() > before, "a narrower flow wraps differently");
        }

        #[gpui::test]
        fn a_flow_is_laid_out_again_when_its_text_changes(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let (answer, cx) = cx.add_window_view(|_, cx| Answer {
                state: cx.new(|cx| TextViewState::markdown("Call `foo` now.", cx)),
                width: px(300.),
            });
            cx.run_until_parked();
            draw(cx);
            let before = layouts();

            answer.update(cx, |answer, cx| {
                answer.state.update(cx, |state, cx| {
                    state.set_text("Call `foo` and `bar` now.", cx);
                })
            });
            cx.run_until_parked();
            draw(cx);

            assert!(layouts() > before, "a new text has a new layout");
        }
    }

    /// A resize changes the column's width every frame: the widths still
    /// measured (unconstrained, max-content) stay, the stale ones go.
    #[test]
    fn a_flow_keeps_the_widths_it_used_last() {
        let measured_at = |width: usize| {
            Rc::new(InlineFlowLayout {
                wrap_width: Some(px(width as f32)),
                ..Default::default()
            })
        };
        let mut state = InlineFlowFrameState::default();
        for width in 0..LAYOUTS_PER_FLOW {
            state.push_layout(measured_at(width));
        }

        assert!(state.layout_at(Some(px(0.))).is_some());
        state.push_layout(measured_at(LAYOUTS_PER_FLOW));

        assert!(state.layout_at(Some(px(0.))).is_some(), "a width in use");
        assert!(
            state.layout_at(Some(px(1.))).is_none(),
            "the least recently used"
        );
    }

    /// If a trailing sizing probe leaves a mismatched layout in `measured`,
    /// `take_for_bounds` recovers the measured layout matching `bounds`.
    #[test]
    fn prepaint_recovers_cached_layout_after_stale_probe() {
        let wrapped = Rc::new(InlineFlowLayout {
            wrap_width: Some(px(240.)),
            size: size(px(230.), px(64.)),
            ..Default::default()
        });
        let probe = Rc::new(InlineFlowLayout {
            wrap_width: None,
            size: size(px(600.), px(16.)),
            ..Default::default()
        });
        let bounds = size(px(240.), px(64.));
        let mut node = FlowNodeLayouts::default();
        node.push(wrapped.clone());
        node.push(probe);
        let chosen = node.take_for_bounds(bounds, WhiteSpace::Normal).unwrap();
        assert!(Rc::ptr_eq(&chosen, &wrapped));

        // While GPUI measures nothing, what was painted last is painted again.
        let chosen = node.take_for_bounds(bounds, WhiteSpace::Normal).unwrap();
        assert!(Rc::ptr_eq(&chosen, &wrapped));

        // A probe of the final size may still place an image sized in percent
        // elsewhere.
        let probe = Rc::new(InlineFlowLayout {
            wrap_width: Some(px(300.)),
            size: bounds,
            ..Default::default()
        });
        node.push(wrapped.clone());
        node.push(probe.clone());
        let chosen = node.take_for_bounds(bounds, WhiteSpace::Normal).unwrap();
        assert!(Rc::ptr_eq(&chosen, &wrapped));

        // A new measurement that fits goes before what was painted last.
        node.push(probe.clone());
        let chosen = node.take_for_bounds(bounds, WhiteSpace::Normal).unwrap();
        assert!(Rc::ptr_eq(&chosen, &probe));
    }

    #[test]
    fn atomic_objects_wrap_and_share_a_baseline_at_multiple_font_sizes() {
        use super::super::inline::test_draw::in_prepaint;
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::TestApp;
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        in_prepaint(&mut app, |window, cx| {
            for scale in [1., 1.5, 2.] {
                let style = TextStyle {
                    font_family: BODY.into(),
                    font_size: px(16. * scale).into(),
                    ..Default::default()
                };
                let items = vec![
                    MeasureItem::Text {
                        text: "中文 ".into(),
                        links: Arc::default(),
                        highlights: Arc::default(),
                    },
                    MeasureItem::Object {
                        text: "x²".into(),
                        id: 0,
                        renderer: Arc::new(|_, _, _| None),
                        style: Default::default(),
                    },
                    MeasureItem::Object {
                        text: "y²".into(),
                        id: 1,
                        renderer: Arc::new(|_, _, _| None),
                        style: Default::default(),
                    },
                    MeasureItem::Text {
                        text: " English".into(),
                        links: Arc::default(),
                        highlights: Arc::default(),
                    },
                ];
                for width in [1., 30., 80., 500.] {
                    let layout = layout_flow(
                        &items,
                        &[None, None, None, None],
                        &style,
                        Some(px(width)),
                        window,
                        cx,
                    );
                    let objects: Vec<_> = layout
                        .fragments
                        .iter()
                        .filter_map(|fragment| match fragment {
                            PositionedFragment::Object { origin, object, .. } => {
                                Some((origin, object))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(objects.len(), 2);
                    for (origin, object) in &objects {
                        assert!(object.metrics.size.width <= px(width));
                        assert!(origin.y >= px(0.));
                        assert!(origin.y + object.metrics.size.height <= layout.size.height);
                    }
                    if width == 500. {
                        assert_eq!(
                            objects[0].0.y + objects[0].1.metrics.baseline,
                            objects[1].0.y + objects[1].1.metrics.baseline
                        );
                    }
                }
            }
        });
    }

    #[test]
    fn inline_image_without_explicit_size_is_drawn_at_its_intrinsic_size() {
        let intrinsic_size = size(px(160.), px(40.));

        let measured = image_size(None, None, Some(intrinsic_size), px(20.), px(16.));

        assert_eq!(measured, intrinsic_size);
    }

    #[test]
    fn inline_image_before_it_loads_keeps_a_compact_square() {
        let measured = image_size(None, None, None, px(20.), px(16.));

        assert_eq!(measured, size(px(15.), px(15.)));
    }

    /// An image source whose loader has already given up on it.
    fn failed_image() -> ImageSource {
        ImageSource::from(|_: &mut Window, _: &mut App| {
            Some(Err(gpui::ImageCacheError::Asset("not found".into())))
        })
    }

    /// Measures an image alone, during a frame's prepaint as a flow does:
    /// an image is only measured while elements are laid out.
    fn measure_alone(
        source: ImageSource,
        alt: &str,
        width: Option<DefiniteLength>,
    ) -> (Size<Pixels>, Pixels) {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{Context, IntoElement, Render, Styled as _, TestApp};

        struct Probe {
            source: ImageSource,
            alt: SharedString,
            width: Option<DefiniteLength>,
            measured: Rc<Cell<Option<Size<Pixels>>>>,
        }

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (source, alt, width) = (self.source.clone(), self.alt.clone(), self.width);
                let measured = self.measured.clone();
                canvas(
                    move |_, window, cx| {
                        let style = TextStyle {
                            font_family: BODY.into(),
                            font_size: AbsoluteLength::Pixels(px(10.)),
                            ..Default::default()
                        };
                        let (line_height, rem_size) = (px(20.), px(16.));
                        let image = measure_image_size(
                            0,
                            &source,
                            &alt,
                            width,
                            None,
                            &style,
                            line_height,
                            rem_size,
                            window,
                            cx,
                        );
                        measured.set(Some(image_size(width, None, image, line_height, rem_size)));
                    },
                    |_, _, _, _| {},
                )
                .size_full()
            }
        }

        let measured = Rc::new(Cell::new(None));
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Probe {
            source,
            alt: SharedString::from(alt.to_string()),
            width,
            measured: measured.clone(),
        });
        window.draw();
        (
            measured.get().expect("measured in prepaint"),
            WideMonoTextSystem::width_of(alt, BODY, px(10.)),
        )
    }

    /// Like a browser, an image that cannot be had keeps the room of a broken
    /// image icon and its alt text, a line high, instead of a blank square.
    #[test]
    fn inline_image_that_fails_to_load_takes_the_room_of_its_alt_text() {
        let (measured, alt_width) = measure_alone(failed_image(), "The build graph", None);
        let (icon, gap) = broken_image_metrics(px(10.));

        assert_eq!(measured, size((icon + gap + alt_width).ceil(), px(20.)));
    }

    #[test]
    fn inline_image_without_alt_that_fails_to_load_keeps_its_icon() {
        let (measured, _) = measure_alone(failed_image(), "", None);

        assert_eq!(measured, size(px(10.), px(20.)));
    }

    #[test]
    fn inline_image_that_fails_to_load_keeps_a_size_it_was_given() {
        let width = Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(40.))));
        let (measured, _) = measure_alone(failed_image(), "The build graph", width);

        // The given width, a line high: what a pending image with it keeps.
        assert_eq!(measured, size(px(40.), px(20.)));
    }

    #[test]
    fn inline_image_still_loading_is_not_taken_for_a_broken_one() {
        let loading = ImageSource::from(|_: &mut Window, _: &mut App| None);
        let (measured, _) = measure_alone(loading, "The build graph", None);

        assert_eq!(measured, size(px(15.), px(15.)));
    }

    /// The broken image is drawn in the flow: its icon and alt text paint in
    /// the room the layout gave it, and a table measures the flow the same
    /// way.
    #[gpui::test]
    fn a_flow_draws_a_broken_image_with_its_alt_text(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, IntoElement, ParentElement as _, Render, Styled as _};

        fn items() -> Vec<InlineFlowItem> {
            vec![InlineFlowItem::Image {
                source: failed_image(),
                link: None,
                title: "The build graph".into(),
                alt: "The build graph".into(),
                width: None,
                height: None,
                vertical_align: VerticalAlign::default(),
                span: None,
            }]
        }

        #[derive(Default)]
        struct Flow {
            measured: Rc<Cell<Option<(Pixels, Size<Pixels>, Pixels)>>>,
        }

        impl Render for Flow {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let measured = self.measured.clone();
                div()
                    .w(px(300.))
                    .child(InlineFlow::new("flow", items(), None))
                    .child(
                        canvas(
                            move |_, window, cx| {
                                let text_style = window.text_style();
                                let broken = broken_image_size(
                                    "The build graph",
                                    &text_style,
                                    window.line_height(),
                                    window.rem_size(),
                                    window,
                                );
                                let width = intrinsic_width(&items(), window, cx);
                                let font_size = text_style.font_size.to_pixels(window.rem_size());
                                measured.set(Some((width, broken, font_size)));
                            },
                            |_, _, _, _| {},
                        )
                        .size(px(1.)),
                    )
            }
        }

        cx.update(crate::init);
        let measured = Rc::new(Cell::new(None));
        let (_, cx) = cx.add_window_view({
            let measured = measured.clone();
            move |_, _| Flow { measured }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let (width, broken, font_size) = measured.get().expect("measured in prepaint");
        assert_eq!(width, broken.width);
        let (icon, gap) = broken_image_metrics(font_size);
        assert!(
            broken.width > icon + gap,
            "{broken:?} has room for the alt text"
        );
    }

    #[test]
    fn inline_image_wider_than_the_wrap_is_narrowed_to_it() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{AbsoluteLength, Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(10.)),
            ..Default::default()
        };
        let items = vec![MeasureItem::Image {
            source: SharedUri::from("https://example.com/photo.png").into(),
            alt: SharedString::default(),
            width: None,
            height: None,
            vertical_align: VerticalAlign::default(),
        }];
        let image_sizes = vec![Some(size(px(200.), px(60.)))];

        let layout = window.update(|_, window, cx| {
            layout_flow(&items, &image_sizes, &style, Some(px(100.)), window, cx)
        });

        let image = layout
            .fragments
            .iter()
            .find_map(|fragment| match fragment {
                PositionedFragment::Image { size, .. } => Some(*size),
                _ => None,
            })
            .expect("the image is laid out as a fragment");
        assert_eq!(image, size(px(100.), px(30.)));
        assert!(
            layout.size.width <= px(100.),
            "flow width {:?} exceeds wrap width {:?}",
            layout.size.width,
            px(100.)
        );
    }

    #[test]
    fn inline_image_width_in_percent_is_of_the_wrap_width() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{AbsoluteLength, Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(10.)),
            line_height: px(20.).into(),
            ..Default::default()
        };
        let loaded = Some(size(px(200.), px(50.)));

        for (percent, measured, expected) in [
            (0.25, loaded, size(px(100.), px(25.))),
            (1., loaded, size(px(400.), px(100.))),
            (0.25, None, size(px(100.), px(20.))),
        ] {
            let items = vec![MeasureItem::Image {
                source: SharedUri::from("https://example.com/photo.png").into(),
                alt: SharedString::default(),
                width: Some(relative(percent)),
                height: None,
                vertical_align: VerticalAlign::default(),
            }];
            let layout = window.update(|_, window, cx| {
                layout_flow(&items, &[measured], &style, Some(px(400.)), window, cx)
            });

            let image = layout.fragments.iter().find_map(|fragment| match fragment {
                PositionedFragment::Image { size, .. } => Some(*size),
                _ => None,
            });
            assert_eq!(image, Some(expected));
        }
    }

    /// An inline image sits on the text baseline by default, as in browsers,
    /// and `vertical_align` moves it like CSS `vertical-align` (#4424).
    #[test]
    fn inline_image_vertical_align_places_it_against_the_text() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{AbsoluteLength, Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(20.)),
            ..Default::default()
        };
        let image_height = px(6.);
        let mut place = |align: VerticalAlign| {
            let items = vec![
                MeasureItem::Text {
                    text: "Hxy ".into(),
                    links: Arc::from([]),
                    highlights: Arc::from([]),
                },
                MeasureItem::Image {
                    source: SharedUri::from("https://example.com/emoji.png").into(),
                    alt: SharedString::default(),
                    width: None,
                    height: None,
                    vertical_align: align,
                },
            ];
            let image_sizes = vec![None, Some(size(px(6.), image_height))];
            let layout = window.update(|_, window, cx| {
                layout_flow(&items, &image_sizes, &style, None, window, cx)
            });
            let line_height = layout.size.height;
            let top = layout
                .fragments
                .iter()
                .find_map(|fragment| match fragment {
                    PositionedFragment::Image { origin, .. } => Some(origin.y),
                    _ => None,
                })
                .expect("the image is laid out");
            (top, line_height)
        };

        let (top, line_height) = place(VerticalAlign::Top);
        assert_eq!(top, px(0.), "top on the line top");
        let (bottom_top, _) = place(VerticalAlign::Bottom);
        assert!(
            bottom_top + image_height <= line_height,
            "bottom inside the line"
        );
        let (baseline_top, _) = place(VerticalAlign::Baseline);
        assert!(
            baseline_top < bottom_top,
            "the baseline is above the line bottom by the descent"
        );
        let (middle_top, _) = place(VerticalAlign::Middle);
        assert!(middle_top < baseline_top, "middle sits above the baseline");
        let (text_top, _) = place(VerticalAlign::TextTop);
        assert!(text_top < middle_top, "text-top sits above middle");
        assert!(top <= text_top, "the line top is at or above the text top");
    }

    /// `top` and `bottom` align with the whole line box, not the text line:
    /// an image that rises above the text moves a `top` image up with the
    /// line top, and a `top` image taller than the line grows it downward.
    #[test]
    fn top_and_bottom_images_align_with_the_line_box() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{AbsoluteLength, Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(20.)),
            ..Default::default()
        };
        let image = |vertical_align| MeasureItem::Image {
            source: SharedUri::from("https://example.com/emoji.png").into(),
            alt: SharedString::default(),
            width: None,
            height: None,
            vertical_align,
        };
        let mut images = |aligns: &[(VerticalAlign, Pixels)]| {
            let mut items = vec![MeasureItem::Text {
                text: "Hxy ".into(),
                links: Arc::from([]),
                highlights: Arc::from([]),
            }];
            let mut image_sizes = vec![None];
            for &(align, height) in aligns {
                items.push(image(align));
                image_sizes.push(Some(size(px(6.), height)));
            }
            let layout = window.update(|_, window, cx| {
                layout_flow(&items, &image_sizes, &style, None, window, cx)
            });
            let tops = layout
                .fragments
                .iter()
                .filter_map(|fragment| match fragment {
                    PositionedFragment::Image { origin, .. } => Some(origin.y),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (tops, layout.size.height)
        };

        let (alone, _) = images(&[(VerticalAlign::Middle, px(60.))]);
        let (tops, height) = images(&[
            (VerticalAlign::Middle, px(60.)),
            (VerticalAlign::Top, px(20.)),
            (VerticalAlign::Bottom, px(20.)),
        ]);
        assert_eq!(tops[0], alone[0], "top and bottom do not move the others");
        assert_eq!(tops[1], px(0.), "top takes the line top");
        assert_eq!(tops[2] + px(20.), height, "bottom takes the line bottom");

        let (_, text_only) = images(&[]);
        let (tops, height) = images(&[(VerticalAlign::Top, text_only * 3.)]);
        assert_eq!(tops[0], px(0.), "a tall top image starts at the line top");
        assert_eq!(height, text_only * 3., "and grows the line downward only");
    }

    /// Line breaking must see the width of an inline code span in its own
    /// family. With a body-font-only wrapper the span below is measured at
    /// half its shaped width, the line is kept whole, and the flow reports a
    /// width past `wrap_width`.
    #[test]
    fn inline_code_near_the_wrap_width_does_not_overflow_the_flow() {
        use super::super::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::{AbsoluteLength, Empty, HighlightStyle, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);

        let font_size = px(10.);
        let text_style = TextStyle {
            font_family: SharedString::from(BODY),
            font_size: AbsoluteLength::Pixels(font_size),
            ..Default::default()
        };
        let lead = SharedString::from("See ");
        let tail_text = " with code_span_here end";
        let code = tail_text.find("code_span_here").unwrap();
        let code_range = code..code + "code_span_here".len();
        let code_highlight = InlineHighlight {
            style: HighlightStyle::default(),
            font_family: Some(SharedString::from(MONO)),
            font_size_scale: None,
            code_style: None,
            ..Default::default()
        };
        let items = vec![
            MeasureItem::Text {
                text: lead,
                links: Arc::default(),
                highlights: Arc::default(),
            },
            MeasureItem::Image {
                source: SharedUri::from("https://example.com/badge.png").into(),
                alt: SharedString::default(),
                width: None,
                height: None,
                vertical_align: VerticalAlign::default(),
            },
            MeasureItem::Text {
                text: SharedString::from(tail_text),
                links: Arc::default(),
                highlights: Arc::from([(code_range, code_highlight)]),
            },
        ];
        let image_size = size(px(10.), px(10.));
        let image_sizes = vec![None, Some(image_size), None];
        // Body text, the image and the mono span fill the wrap width exactly;
        // the trailing "end" only fits if the span is under-measured.
        let wrap_width = WideMonoTextSystem::width_of("See  with  ", BODY, font_size)
            + image_size.width
            + WideMonoTextSystem::width_of("code_span_here", MONO, font_size);

        let layout = window.update(|_, window, cx| {
            layout_flow(
                &items,
                &image_sizes,
                &text_style,
                Some(wrap_width),
                window,
                cx,
            )
        });

        assert!(
            layout.size.width <= wrap_width,
            "flow width {:?} exceeds wrap width {:?}",
            layout.size.width,
            wrap_width
        );
        let mono_fragment_width = layout
            .fragments
            .iter()
            .find_map(|fragment| match fragment {
                PositionedFragment::Text { text, size, .. } if text.contains("code_span_here") => {
                    Some(size.width)
                }
                _ => None,
            })
            .expect("the code span is laid out as a text fragment");
        assert!(
            mono_fragment_width >= WideMonoTextSystem::width_of("code_span_here", MONO, font_size),
            "the code span fragment is shaped in the mono family"
        );
        // The image sits vertically centred in its line, so line membership is
        // read off the text fragments only.
        let text_lines = layout
            .fragments
            .iter()
            .filter_map(|fragment| match fragment {
                PositionedFragment::Text { text, origin, .. } => Some((text.trim(), origin.y)),
                PositionedFragment::Image { .. } | PositionedFragment::Object { .. } => None,
            })
            .collect::<Vec<_>>();
        let first_y = text_lines[0].1;
        assert!(
            text_lines
                .iter()
                .any(|(text, y)| text.contains("code_span_here") && *y == first_y),
            "the span stays on the first line: {text_lines:?}"
        );
        assert!(
            text_lines
                .iter()
                .any(|(text, y)| *text == "end" && *y > first_y),
            "the trailing word wraps to a second line: {text_lines:?}"
        );
    }
    /// The text of each row of `layout`, with an image or object as `▣`.
    fn row_texts(layout: &InlineFlowLayout) -> Vec<String> {
        let mut rows: Vec<(Pixels, String)> = Vec::new();
        for fragment in &layout.fragments {
            let (top, text) = match fragment {
                PositionedFragment::Text {
                    selection_bounds,
                    text,
                    ..
                } => (selection_bounds.top(), text.to_string()),
                PositionedFragment::Object {
                    selection_bounds, ..
                } => (selection_bounds.top(), "▣".to_string()),
                PositionedFragment::Image { origin, .. } => (origin.y, "▣".to_string()),
            };
            match rows.last_mut() {
                Some((row_top, row)) if *row_top == top => row.push_str(&text),
                _ => rows.push((top, text)),
            }
        }
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Kerning sets a shaped run narrower than the sum of its characters
    /// measured one at a time, which is what the line wrapper adds up. A word
    /// that fits once shaped stays on its line, as in GPUI's plain text, and
    /// one that does not still wraps.
    #[test]
    fn a_word_that_fits_once_kerned_stays_on_the_line() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem, with_kerning};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(10.)),
            ..Default::default()
        };
        let mut rows = |text: &str, kerning: f32, width: f32| {
            let items = vec![MeasureItem::Text {
                text: SharedString::from(text.to_string()),
                links: Arc::default(),
                highlights: Arc::default(),
            }];
            let layout = with_kerning(kerning, || {
                window.update(|_, window, cx| {
                    layout_flow(&items, &[None], &style, Some(px(width)), window, cx)
                })
            });
            row_texts(&layout)
        };

        // 5px a character alone, 1px of kerning between neighbours: "aa bb "
        // adds up to 30px and is shaped at 24px.
        assert_eq!(rows("aa bb cc", 100., 27.), ["aa bb ", "cc"]);
        assert_eq!(
            rows("aa bb cc", 100., 24.),
            ["aa bb ", "cc"],
            "exactly as wide"
        );
        assert_eq!(
            rows("aa bb cc", 100., 23.5),
            ["aa ", "bb cc"],
            "just too narrow"
        );
        // GPUI caches shaped lines by their text, so this one is new text.
        assert_eq!(rows("dd ee ff", 0., 27.), ["dd ", "ee ff"], "no kerning");
        assert_eq!(rows("aa bb cc", 100., 20.), ["aa ", "bb ", "cc"]);
        // A word moved up keeps its closing mark: no break comes before it.
        // "aa bb. " is shaped at 28px; at 26px its space does not fit, which
        // GPUI's plain text wraps before "bb." too.
        assert_eq!(rows("aa bb. cc", 100., 28.), ["aa bb. ", "cc"]);
        assert_eq!(rows("aa bb. cc", 100., 26.), ["aa ", "bb. cc"]);
        assert_eq!(rows("aa (bb) cc", 100., 32.), ["aa (bb) ", "cc"]);
    }

    /// A paragraph with an inline object wraps its text where GPUI's plain
    /// text layout wraps the same text, at every width, when kerning makes
    /// shaped runs narrower than their summed characters.
    #[test]
    fn a_paragraph_with_an_object_wraps_like_plain_text_when_kerned() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem, with_kerning};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let font_size = px(10.);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(font_size),
            ..Default::default()
        };
        let text = "The quick brown fox jumps over the lazy dog, and then it naps. \
            Wrapping should not change when an object joins the paragraph.";
        let items = vec![
            MeasureItem::Text {
                text: SharedString::from(format!("{text}\n")),
                links: Arc::default(),
                highlights: Arc::default(),
            },
            MeasureItem::Image {
                source: SharedUri::from("https://example.com/formula.png").into(),
                alt: SharedString::default(),
                width: None,
                height: None,
                vertical_align: VerticalAlign::default(),
            },
        ];
        let image_sizes = [None, Some(size(px(12.), px(12.)))];

        let mut differ = Vec::new();
        for width in (60..=300).map(|n| px(n as f32)) {
            let (flow, plain) = with_kerning(60., || {
                window.update(|_, window, cx| {
                    let flow = layout_flow(&items, &image_sizes, &style, Some(width), window, cx);
                    let lines = window
                        .text_system()
                        .shape_text(
                            SharedString::from(text),
                            font_size,
                            &[style.to_run(text.len())],
                            Some(width),
                            None,
                        )
                        .unwrap();
                    let line = &lines[0];
                    let mut plain = Vec::new();
                    let mut start = 0;
                    for boundary in line.wrap_boundaries() {
                        let end = line.unwrapped_layout.runs[boundary.run_ix].glyphs
                            [boundary.glyph_ix]
                            .index;
                        plain.push(text[start..end].to_string());
                        start = end;
                    }
                    plain.push(text[start..].to_string());
                    (flow, plain)
                })
            });
            let mut rows = row_texts(&flow);
            assert_eq!(rows.pop().as_deref(), Some("▣"), "at {width:?}");
            if rows != plain {
                differ.push((width, rows, plain));
            }
        }
        assert!(differ.is_empty(), "{differ:#?}");
    }

    /// A box that shrinks to its text lays the flow out again at the width it
    /// measured, which has to wrap the same way.
    #[test]
    fn a_flow_wraps_the_same_at_the_width_it_measured() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem, with_kerning};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(10.)),
            ..Default::default()
        };
        let mut differ = Vec::new();
        for text in ["aaaa bbbb cc", "aaaa bbbb  cc", "aaaa bbbb \ncc"] {
            let items = vec![MeasureItem::Text {
                text: SharedString::from(text),
                links: Arc::default(),
                highlights: Arc::default(),
            }];
            let widths = (20..=80).map(|width| Some(px(width as f32)));
            for width in widths.chain([None]) {
                let (first, again) = with_kerning(0., || {
                    window.update(|_, window, cx| {
                        let first = layout_flow(&items, &[None], &style, width, window, cx);
                        let shrunk = Some(first.size.width);
                        let again = layout_flow(&items, &[None], &style, shrunk, window, cx);
                        (first, again)
                    })
                });
                if row_texts(&first) != row_texts(&again) {
                    differ.push((
                        width,
                        first.size.width,
                        row_texts(&first),
                        row_texts(&again),
                    ));
                }
            }
        }
        assert!(differ.is_empty(), "{differ:#?}");
    }

    /// Re-measuring an inline-code flow at the width it reported (or after
    /// integer floor/round snapping) must never wrap onto more lines, even with
    /// kerning, fractional font sizes, or oversized words.
    #[test]
    fn inline_code_flow_measurement_is_idempotent_across_widths_and_kerning() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem, with_kerning};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);

        let repeated_words = format!("prefix `a` {}", "word ".repeat(30));
        let ship_prompt = "Run `/ship <additional instructions>` to commit these changes, \
            push the branch to the intended remote, and monitor the PR until merged.\n\n\
            Follow up with `cargo test` if CI reports a failure in an unrelated crate.";
        let long_unbroken = "prefix `a` supercalifragilisticexpialidocious end";

        let mut failures = Vec::new();
        for (label, source) in [
            ("repeated_words", repeated_words.as_str()),
            ("ship_prompt", ship_prompt),
            ("long_unbroken", long_unbroken),
        ] {
            let items = vec![marked_text(source)];
            for font_size in [px(10.), px(14.), px(13.3)] {
                let style = TextStyle {
                    font_family: BODY.into(),
                    font_size: AbsoluteLength::Pixels(font_size),
                    ..Default::default()
                };
                for kerning in [0., 60., -60.] {
                    for width_int in (80..=420).step_by(7) {
                        for frac in [0., 0.3] {
                            let width = Some(px(width_int as f32 + frac));
                            with_kerning(kerning, || {
                                window.update(|_, window, cx| {
                                    let first =
                                        layout_flow(&items, &[None], &style, width, window, cx);
                                    for (mode, candidate) in [
                                        ("exact", first.size.width),
                                        ("floor", first.size.width.floor()),
                                        ("round", first.size.width.round()),
                                    ] {
                                        let second = layout_flow(
                                            &items,
                                            &[None],
                                            &style,
                                            Some(candidate),
                                            window,
                                            cx,
                                        );
                                        if second.size.height > first.size.height
                                            || second.lines.len() > first.lines.len()
                                        {
                                            failures.push((
                                                label,
                                                font_size,
                                                kerning,
                                                width,
                                                mode,
                                                first.size,
                                                first.lines.len(),
                                                second.size,
                                                second.lines.len(),
                                            ));
                                        }
                                    }
                                });
                            });
                        }
                    }
                }
            }
        }
        let exact_failures: Vec<_> = failures
            .iter()
            .filter(|f| f.4 == "exact")
            .take(10)
            .collect();
        let exact_count = failures.iter().filter(|f| f.4 == "exact").count();
        let floor_count = failures.iter().filter(|f| f.4 == "floor").count();
        let round_count = failures.iter().filter(|f| f.4 == "round").count();
        assert!(
            failures.is_empty(),
            "inline flow wrapped onto more lines on re-measure (exact={exact_count}, floor={floor_count}, round={round_count}; exact samples: {exact_failures:#?}, first 5 overall: {:#?})",
            &failures[..failures.len().min(5)]
        );
    }

    #[test]
    fn a_period_or_space_after_inline_code_as_wide_as_the_line_stays_on_it() {
        use super::super::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::{AbsoluteLength, Empty, HighlightStyle, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let font_size = px(10.);
        let text_style = TextStyle {
            font_family: SharedString::from(BODY),
            font_size: AbsoluteLength::Pixels(font_size),
            ..Default::default()
        };
        let code_highlight = InlineHighlight {
            style: HighlightStyle::default(),
            font_family: Some(SharedString::from(MONO)),
            font_size_scale: None,
            code_style: None,
            ..Default::default()
        };
        let mut lines = |text: &'static str, span: &str| {
            let code = text.find(span).unwrap();
            let items = vec![MeasureItem::Text {
                text: SharedString::from(text),
                links: Arc::default(),
                highlights: Arc::from([(code..code + span.len(), code_highlight.clone())]),
            }];
            let wrap_width = WideMonoTextSystem::width_of(span, MONO, font_size);
            let layout = window.update(|_, window, cx| {
                layout_flow(&items, &[None], &text_style, Some(wrap_width), window, cx)
            });
            let mut lines: Vec<(Pixels, String)> = Vec::new();
            for fragment in &layout.fragments {
                if let PositionedFragment::Text { text, origin, .. } = fragment {
                    match lines.last_mut() {
                        Some((y, line)) if *y == origin.y => line.push_str(&text),
                        _ => lines.push((origin.y, text.to_string())),
                    }
                }
            }
            let lines = lines.into_iter().map(|(_, line)| line).collect::<Vec<_>>();
            (lines, layout.size.width <= wrap_width)
        };

        assert_eq!(
            lines("It's transform_columns. Next.", "transform_columns").0,
            ["It's ", "transform_columns. ", "Next."]
        );
        assert_eq!(
            lines("It's transform_columns. Next.", "transform_columns."),
            (
                vec!["It's ".into(), "transform_columns. ".into(), "Next.".into()],
                true
            )
        );
        let (wrapped, _) = lines("Use transform_columns:a now", "transform_columns:a");
        let wrapped: Vec<_> = wrapped.iter().map(|line| line.trim()).collect();
        assert_eq!(wrapped, ["Use", "transform_columns:a", "now"]);
    }
    #[test]
    fn long_inline_code_wraps_in_mixed_flow() {
        use super::super::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::{Empty, TestApp};
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(10.)),
            ..Default::default()
        };
        for text in [
            "one two three four five six",
            "very_long_unbroken_identifier",
            "你好世界你好世界你好世界",
            "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}",
        ] {
            let items = vec![
                MeasureItem::Image {
                    source: SharedUri::from("https://example.com/icon.png").into(),
                    alt: SharedString::default(),
                    width: None,
                    height: None,
                    vertical_align: VerticalAlign::default(),
                },
                MeasureItem::Text {
                    text: text.into(),
                    links: Arc::default(),
                    highlights: Arc::from([(
                        0..text.len(),
                        InlineHighlight {
                            font_family: Some(MONO.into()),
                            ..Default::default()
                        },
                    )]),
                },
            ];
            let image_sizes = vec![Some(size(px(10.), px(10.))), None];
            let layout = window.update(|_, window, cx| {
                layout_flow(&items, &image_sizes, &style, Some(px(100.)), window, cx)
            });
            assert!(layout.size.width <= px(100.), "{text:?}: {:?}", layout.size);
            let reconstructed: String = layout
                .fragments
                .iter()
                .filter_map(|fragment| match fragment {
                    PositionedFragment::Text { text, .. } => Some(text.as_ref()),
                    _ => None,
                })
                .collect();
            assert_eq!(reconstructed, text);
        }
    }

    /// An oversized code word counts its insets once per line, not once per
    /// character, so it fills each line instead of wrapping at about half.
    /// Insets wider than a character make the wrapper overfill a line, which
    /// `line_ranges` then shrinks back to fit.
    #[test]
    fn long_inline_code_word_fills_each_line() {
        use super::super::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let font_size = px(10.);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(font_size),
            ..Default::default()
        };
        let text = "0123456789abcdefghijklmnopqrstuvwxyz0123";
        let char_width = WideMonoTextSystem::width_of("0", MONO, font_size);

        for (code_style, padding) in [
            (None, px(INLINE_CODE_PADDING * 2.)),
            (Some(StyleRefinement::default().px(px(12.))), px(24.)),
        ] {
            let items = vec![MeasureItem::Text {
                text: text.into(),
                links: Arc::default(),
                highlights: Arc::from([(
                    0..text.len(),
                    InlineHighlight {
                        font_family: Some(MONO.into()),
                        font_size_scale: Some(1.),
                        code_style,
                        ..Default::default()
                    },
                )]),
            }];
            let wrap_width = char_width * 9. + padding;

            let layout = window.update(|_, window, cx| {
                layout_flow(&items, &[None], &style, Some(wrap_width), window, cx)
            });

            let lines = layout
                .fragments
                .iter()
                .filter_map(|fragment| match fragment {
                    PositionedFragment::Text { text, .. } => Some(text.as_ref()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                lines,
                ["012345678", "9abcdefgh", "ijklmnopq", "rstuvwxyz", "0123"],
                "padding {padding:?}"
            );
            assert!(layout.size.width <= wrap_width, "{:?}", layout.size);
        }
    }

    /// One chunk of a streamed reply, with `code` and **bold** marks.
    const CHUNK: &str = "Some prose with `inline code` and **bold text** here. ";

    /// One text item from `source`, with its `code` and **bold** marked the
    /// way the Markdown renderer marks them.
    fn marked_text(source: &str) -> MeasureItem {
        use gpui::{FontWeight, HighlightStyle};

        let mut text = String::new();
        let mut highlights = Vec::new();
        for (ix, part) in source.split('`').enumerate() {
            let start = text.len();
            if ix % 2 == 1 {
                text.push_str(part);
                highlights.push((
                    start..text.len(),
                    super::super::inline::test_fonts::inline_code_layout_highlight(
                        HighlightStyle::default(),
                        Some(0.875),
                    ),
                ));
                continue;
            }
            for (ix, part) in part.split("**").enumerate() {
                let start = text.len();
                text.push_str(part);
                if ix % 2 == 1 {
                    highlights.push((
                        start..text.len(),
                        InlineHighlight::from(HighlightStyle {
                            font_weight: Some(FontWeight::BOLD),
                            ..Default::default()
                        }),
                    ));
                }
            }
        }
        MeasureItem::Text {
            text: text.into(),
            links: Arc::default(),
            highlights: highlights.into(),
        }
    }

    /// A wrapped line looks at what is on it, not at the rest of its
    /// paragraph: a reply twice as long is twice the work to lay out, where
    /// rescanning the rest for every line made it four times.
    #[test]
    fn a_wrapped_line_costs_what_is_on_it() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(10.)),
            ..Default::default()
        };
        let mut work = |chunks: usize| {
            let items = vec![marked_text(&CHUNK.repeat(chunks))];
            let before = LINE_WORK.with(|work| work.get());
            let layout = window.update(|_, window, cx| {
                layout_flow(&items, &[None], &style, Some(px(200.)), window, cx)
            });
            let mut rows = layout
                .fragments
                .iter()
                .filter_map(|fragment| match fragment {
                    PositionedFragment::Text {
                        selection_bounds, ..
                    } => Some(selection_bounds.top()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            rows.dedup();
            (LINE_WORK.with(|work| work.get()) - before, rows.len())
        };

        let (short, short_lines) = work(40);
        let (long, _) = work(80);

        assert!(short_lines > 40, "the reply wraps into {short_lines} lines");
        assert!(
            long * 2 < short * 5,
            "{short} units for 40 chunks, {long} for 80"
        );
    }

    /// A line hands the wrapper its hard line only up to a cut, and a longer
    /// stretch when that holds no break. It must break where the wrapper
    /// breaks the whole rest of the hard line.
    #[test]
    fn a_line_cut_short_for_the_wrapper_breaks_where_the_whole_rest_does() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{Empty, IndentAdjustment, TestApp, font};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        // A space then a final quote breaks only when a letter follows. The
        // quote ends at the first line's reach, so a cut there would hide
        // the letter that decides it.
        let quote = "and a « quoted »";
        let lead = "Some prose here. ".repeat(20);
        let prose = format!(
            "{}{quote}here, 1.5 $(10) “words”. {lead}",
            &lead[..FIRST_WRAP_REACH - quote.len()]
        );
        let cjk = "中文段落，包含全角标点。还有「引号」和更多文字！".repeat(12);
        let marks = "e\u{301}e\u{301} 👍🏽 a\u{308}b ".repeat(30);
        let (head, tail) = prose.split_at(prose.find(" here").unwrap());
        // `None` is a 400-byte element, such as a code span, with no cut.
        let fixtures = [
            vec![Some(&*prose)],
            vec![Some(&*cjk)],
            vec![Some(&*marks)],
            vec![Some(head), None, Some(tail)],
        ];
        window.update(|_, window, _| {
            let mut wrapper = window.text_system().line_wrapper(font(BODY), px(10.));
            for (fixture, parts) in fixtures.iter().enumerate() {
                // A break at each of the first 300 characters, past the first reach.
                for width in (0..300).map(|n| px(2.5 + 5. * n as f32)) {
                    let element = || WrapLineFragment::element(px(300.), 400);
                    let parts = parts
                        .iter()
                        .map(|part| part.map_or_else(element, WrapLineFragment::text));
                    let mut fragments = WrapFragments::new(parts.collect());
                    let len = fragments.len;
                    let mut start = 0;
                    while start < len {
                        fragments.start_line(start);
                        let whole = wrapper
                            .wrap_line(
                                &fragments.fragments[fragments.ix..],
                                width,
                                IndentAdjustment::SameIndent,
                            )
                            .next()
                            .map_or(len, |boundary| (start + boundary.ix).min(len));
                        let end = fragments.next_wrap(&mut wrapper, width, start, len);
                        assert_eq!(end, whole, "fixture {fixture} at {width:?} from {start}");
                        start = end;
                    }
                }
            }
        });
    }

    #[test]
    fn inline_code_line_is_as_tall_as_a_plain_line_when_glyphs_overflow_it() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{Empty, HighlightStyle, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(40.)),
            line_height: px(30.).into(),
            ..Default::default()
        };
        let items = vec![MeasureItem::Text {
            text: "a code z".into(),
            links: Arc::default(),
            highlights: Arc::from([(
                2..6,
                super::super::inline::test_fonts::inline_code_layout_highlight(
                    HighlightStyle::default(),
                    Some(0.875),
                ),
            )]),
        }];
        // The 40px glyphs are taller than the 30px line. A plain text line
        // keeps the line height and lets them overflow, so a line with
        // inline code must not grow to fit them.
        window.update(|_, window, cx| {
            let layout = layout_flow(&items, &[None], &style, None, window, cx);
            assert_eq!(layout.size.height, window.pixel_snap(px(30.)));
        });
    }

    #[test]
    fn inline_code_style_keeps_equal_size_prose_separate_and_measures_its_box() {
        use super::super::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::{Empty, HighlightStyle, TestApp, rems};
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        for rem_size in [px(14.), px(28.)] {
            window.update(|_, window, cx| {
                window.set_rem_size(rem_size);
                let text_style = TextStyle {
                    font_family: BODY.into(),
                    font_size: rem_size.into(),
                    ..Default::default()
                };
                let code_style = StyleRefinement::default()
                    .text_size(rems(1.))
                    .px(rems(0.25))
                    .py(rems(0.125))
                    .bg(gpui::red())
                    .border_1()
                    .border_color(gpui::blue())
                    .rounded(rems(0.25));
                let highlight = InlineHighlight {
                    font_family: Some(MONO.into()),
                    font_size_scale: Some(0.875),
                    code_style: Some(code_style.clone()),
                    baseline_shift_em: None,
                    style: HighlightStyle {
                        background_color: Some(gpui::green()),
                        ..Default::default()
                    },
                };
                let items = vec![MeasureItem::Text {
                    text: "before code after".into(),
                    links: Arc::default(),
                    highlights: Arc::from([(7..11, highlight)]),
                }];
                let layout = layout_flow(&items, &[None], &text_style, None, window, cx);
                assert_eq!(layout.fragments.len(), 3);
                for fragment in &layout.fragments {
                    let PositionedFragment::Text {
                        text,
                        size,
                        font_size,
                        code_background,
                        ..
                    } = fragment
                    else {
                        panic!("expected text");
                    };
                    assert_eq!(*font_size, rem_size);
                    if text.as_ref() == "code" {
                        let code = code_background.as_ref().expect("code box");
                        assert_eq!(code.style.background, code_style.background);
                        assert_eq!(code.style.border_color, Some(gpui::blue()));
                        assert_eq!(code.style.corner_radii, code_style.corner_radii);
                        assert_eq!(code.bounds.size.width, size.width);
                        assert_eq!(
                            size.width,
                            WideMonoTextSystem::width_of("code", MONO, rem_size)
                                + rem_size * 0.5
                                + px(2.)
                        );
                    } else {
                        assert!(code_background.is_none());
                        assert_eq!(
                            size.width,
                            WideMonoTextSystem::width_of(text, BODY, rem_size)
                        );
                    }
                }
                // The same insets must be included by wrapping, not just drawing.
                let wrap_width = WideMonoTextSystem::width_of("before ", BODY, rem_size)
                    + WideMonoTextSystem::width_of("code", MONO, rem_size)
                    + rem_size * 0.5
                    + px(1.);
                let wrapped =
                    layout_flow(&items, &[None], &text_style, Some(wrap_width), window, cx);
                assert!(wrapped.size.height > layout.size.height);
                assert!(wrapped.size.width <= wrap_width);
                let reconstructed = wrapped
                    .fragments
                    .iter()
                    .filter_map(|fragment| match fragment {
                        PositionedFragment::Text { text, .. } => Some(text.as_ref()),
                        _ => None,
                    })
                    .collect::<String>();
                assert_eq!(reconstructed, "before code after");
            });
        }
    }

    #[test]
    fn inline_code_box_covers_the_text_of_a_font_without_a_capital_height() {
        use super::super::inline::test_fonts::{
            BODY, WideMonoTextSystem, inline_code_layout_highlight, with_cap_height,
        };
        use gpui::{Empty, HighlightStyle, TestApp};

        let font_size = px(20.);
        let code_box = |cap_height: f32| {
            with_cap_height(cap_height, || {
                let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
                let mut window = app.open_window(|_, _| Empty);
                let style = TextStyle {
                    font_family: BODY.into(),
                    font_size: AbsoluteLength::Pixels(font_size),
                    ..Default::default()
                };
                let items = vec![MeasureItem::Text {
                    text: "a code z".into(),
                    links: Arc::default(),
                    highlights: Arc::from([(
                        2..6,
                        inline_code_layout_highlight(HighlightStyle::default(), None),
                    )]),
                }];
                window.update(|_, window, cx| {
                    layout_flow(&items, &[None], &style, None, window, cx)
                        .fragments
                        .iter()
                        .find_map(|fragment| match fragment {
                            PositionedFragment::Text {
                                code_background, ..
                            } => code_background.as_ref().map(|code| code.bounds),
                            _ => None,
                        })
                        .expect("code box")
                })
            })
        };

        // A stated height is used as it is.
        let stated = code_box(700.);
        assert_eq!(
            stated.size.height - code_box(500.).size.height,
            font_size * 0.2
        );
        // Without one the box is as tall as with a usual one, not a strip
        // along the baseline.
        assert!(stated.size.height > font_size * 0.7);
        assert_eq!(code_box(0.), stated);
    }

    #[test]
    fn inline_code_size_is_relative_and_uses_the_native_body_baseline() {
        use super::super::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::{Empty, HighlightStyle, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        // These are the 16px body size and the example-markdown preview's
        // 1.25x/1.5x inherited text-size zooms.
        for body_size in [16., 20., 24.] {
            let style = TextStyle {
                font_family: BODY.into(),
                font_size: AbsoluteLength::Pixels(px(body_size)),
                ..Default::default()
            };
            let items = vec![MeasureItem::Text {
                text: "a code z".into(),
                links: Arc::default(),
                highlights: Arc::from([(
                    2..6,
                    super::super::inline::test_fonts::inline_code_layout_highlight(
                        HighlightStyle::default(),
                        Some(0.875),
                    ),
                )]),
            }];
            window.update(|_, window, cx| {
                let layout = layout_flow(&items, &[None], &style, None, window, cx);
                let text_fragments = layout
                    .fragments
                    .iter()
                    .filter_map(|fragment| match fragment {
                        PositionedFragment::Text {
                            text,
                            font_size,
                            origin,
                            size,
                            ..
                        } => Some((text.as_ref(), *font_size, origin.y, *size)),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(text_fragments.len(), 3);
                assert_eq!(text_fragments[0].1, px(body_size));
                assert_eq!(text_fragments[1].0, "code");
                assert_eq!(text_fragments[1].1, px(body_size * 0.875));
                // The code run's box stays inside the line, so whatever it
                // paints over its box cannot reach a neighboring line.
                assert!(text_fragments[1].2 >= Pixels::ZERO);
                assert!(text_fragments[1].2 + text_fragments[1].3.height <= layout.size.height);
                assert_eq!(
                    text_fragments[1].3.width,
                    WideMonoTextSystem::width_of("code", MONO, px(body_size * 0.875))
                        + px(INLINE_CODE_PADDING * 2.)
                );

                // GPUI paints shaped lines with positive `LineLayout::descent`.
                // Derive the ordinary body glyph baseline directly from that
                // native-compatible shaped line, rather than `baseline_offset`,
                // whose FontMetrics descent is intentionally signed.
                let body_runs = text_runs(1, &style, &[]);
                let body_line = shape_line("a".into(), px(body_size), &body_runs, window);
                let body_line_height = plain_line_height(&style, window.rem_size(), window);
                let plain_body_baseline = (body_line_height - body_line.ascent - body_line.descent)
                    / 2.
                    + body_line.ascent;
                // The smaller code run fits inside the body line, so the
                // line must be exactly as tall as a plain one.
                assert_eq!(
                    layout.size.height, body_line_height,
                    "{body_size}px line height"
                );
                let mut painted_glyph_baseline =
                    |fragment: &(&str, Pixels, Pixels, Size<Pixels>)| {
                        let runs = if fragment.0 == "code" {
                            text_runs(
                                fragment.0.len(),
                                &style,
                                &[(
                                    0..fragment.0.len(),
                                    super::super::inline::test_fonts::inline_code_layout_highlight(
                                        HighlightStyle::default(),
                                        Some(0.875),
                                    ),
                                )],
                            )
                        } else {
                            text_runs(fragment.0.len(), &style, &[])
                        };
                        let shaped = shape_line(fragment.0.into(), fragment.1, &runs, window);
                        fragment.2
                            + (fragment.3.height - shaped.ascent - shaped.descent) / 2.
                            + shaped.ascent
                    };

                // `origin` is passed unchanged to Inline::paint_origin, so this
                // checks the first body glyph's painted row position, not only
                // the enclosing paragraph height. It must agree with a normal
                // body line and with the adjacent inline-code glyph baseline.
                assert_eq!(
                    text_fragments[0].2,
                    Pixels::ZERO,
                    "{body_size}px body origin"
                );
                assert_eq!(
                    painted_glyph_baseline(&text_fragments[0]),
                    plain_body_baseline,
                    "{body_size}px body glyph baseline"
                );
                assert_eq!(
                    painted_glyph_baseline(&text_fragments[1]),
                    plain_body_baseline,
                    "{body_size}px code glyph baseline"
                );
            });
        }
    }

    #[test]
    fn superscript_and_subscript_layout_relative_to_body_baseline() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use super::super::node::{NodeContext, TextMark, mark_highlight};
        use gpui::{Empty, TestApp};

        fn painted_glyph_baseline(
            window: &mut Window,
            style: &TextStyle,
            text: &str,
            font_size: Pixels,
            origin_y: Pixels,
            box_size: Size<Pixels>,
            highlight: Option<&InlineHighlight>,
        ) -> (Pixels, Pixels, Pixels) {
            let runs = if let Some(highlight) = highlight {
                text_runs(text.len(), style, &[(0..text.len(), highlight.clone())])
            } else {
                text_runs(text.len(), style, &[])
            };
            let shaped = shape_line(text.into(), font_size, &runs, window);
            let baseline =
                origin_y + (box_size.height - shaped.ascent - shaped.descent) / 2. + shaped.ascent;
            let top = baseline - shaped.ascent;
            let bottom = baseline + shaped.descent;
            (baseline, top, bottom)
        }

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let node_cx = NodeContext::default();
        for body_size in [16., 20., 24.] {
            let style = TextStyle {
                font_family: BODY.into(),
                font_size: AbsoluteLength::Pixels(px(body_size)),
                ..Default::default()
            };
            let cases = [
                ("mc2", 2..3, TextMark::default().superscript(), true),
                ("H2O", 1..2, TextMark::default().subscript(), false),
            ];
            for (text, script_range, mark, above) in cases {
                window.update(|_, window, cx| {
                    let highlight = mark_highlight(&mark, &node_cx, cx);
                    let items = vec![MeasureItem::Text {
                        text: text.into(),
                        links: Arc::default(),
                        highlights: Arc::from([(script_range.clone(), highlight.clone())]),
                    }];
                    let layout = layout_flow(&items, &[None], &style, None, window, cx);
                    let body_line_height = plain_line_height(&style, window.rem_size(), window);
                    assert_eq!(layout.size.height, body_line_height);
                    let body_runs = text_runs(1, &style, &[]);
                    let body_line = shape_line("m".into(), px(body_size), &body_runs, window);
                    let plain_body_baseline =
                        (body_line_height - body_line.ascent - body_line.descent) / 2.
                            + body_line.ascent;
                    let script_highlight = Some(&highlight);
                    let fragments: Vec<_> = layout
                        .fragments
                        .iter()
                        .filter_map(|fragment| match fragment {
                            PositionedFragment::Text {
                                text,
                                font_size,
                                origin,
                                size,
                                ..
                            } => Some((text.to_string(), *font_size, origin.y, *size)),
                            _ => None,
                        })
                        .collect();
                    let body = fragments
                        .iter()
                        .find(|(t, size, _, _)| *size == px(body_size) && t.as_str() != "2")
                        .expect("body fragment");
                    let script = fragments
                        .iter()
                        .find(|(t, size, _, _)| t == "2" && *size < px(body_size))
                        .expect("script fragment");
                    assert!(script.1 < body.1, "{text}: script font smaller than body");
                    let (body_baseline, body_top, body_bottom) = painted_glyph_baseline(
                        window, &style, &body.0, body.1, body.2, body.3, None,
                    );
                    let (script_baseline, script_top, script_bottom) = painted_glyph_baseline(
                        window,
                        &style,
                        &script.0,
                        script.1,
                        script.2,
                        script.3,
                        script_highlight,
                    );
                    assert!(script_top >= Pixels::ZERO, "{text}: glyph top inside line");
                    assert!(
                        script_bottom <= layout.size.height,
                        "{text}: glyph bottom inside line"
                    );
                    assert!(body_top >= Pixels::ZERO);
                    assert!(body_bottom <= layout.size.height);
                    if above {
                        assert!(
                            body_baseline > script_baseline,
                            "{text} {body_size}px: superscript must sit above body baseline"
                        );
                    } else {
                        assert!(
                            script_baseline > body_baseline,
                            "{text} {body_size}px: subscript must sit below body baseline"
                        );
                    }
                    assert_eq!(body_baseline, plain_body_baseline, "body on line baseline");
                });
            }
        }
    }

    #[test]
    fn adjacent_superscript_and_subscript_shift_in_opposite_directions() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use super::super::node::{NodeContext, TextMark, mark_highlight};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let node_cx = NodeContext::default();
        window.update(|_, window, cx| {
            let style = TextStyle {
                font_family: BODY.into(),
                font_size: AbsoluteLength::Pixels(px(16.)),
                ..Default::default()
            };
            let sup = mark_highlight(&TextMark::default().superscript(), &node_cx, cx);
            let sub = mark_highlight(&TextMark::default().subscript(), &node_cx, cx);
            let items = vec![MeasureItem::Text {
                text: "xab".into(),
                links: Arc::default(),
                highlights: Arc::from([(1..2, sup), (2..3, sub)]),
            }];
            let layout = layout_flow(&items, &[None], &style, None, window, cx);
            let y = |ch: char| {
                layout
                    .fragments
                    .iter()
                    .find_map(|fragment| match fragment {
                        PositionedFragment::Text { text, origin, .. }
                            if text.as_ref() == &ch.to_string() =>
                        {
                            Some(origin.y)
                        }
                        _ => None,
                    })
                    .expect("fragment")
            };
            let body_y = y('x');
            let super_y = y('a');
            let sub_y = y('b');
            assert!(
                super_y < body_y,
                "superscript above body: body={body_y:?} super={super_y:?}"
            );
            assert!(
                sub_y > body_y,
                "subscript below body: body={body_y:?} sub={sub_y:?}"
            );
            assert!(
                super_y < sub_y,
                "superscript above subscript on one line: super={super_y:?} sub={sub_y:?}"
            );
        });
    }

    /// A superscript that wraps, or that is itself wrapped, stays above the
    /// body baseline of every line it lands on, and the lines stay the plain
    /// line height.
    #[test]
    fn wrapped_superscript_stays_above_each_lines_body_baseline() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use super::super::node::{NodeContext, TextMark, mark_highlight};
        use gpui::{Empty, TestApp};

        fn glyph_baseline(
            window: &mut Window,
            style: &TextStyle,
            text: &str,
            font_size: Pixels,
            origin_y: Pixels,
            box_size: Size<Pixels>,
            highlight: Option<&InlineHighlight>,
        ) -> Pixels {
            let runs = if let Some(highlight) = highlight {
                text_runs(text.len(), style, &[(0..text.len(), highlight.clone())])
            } else {
                text_runs(text.len(), style, &[])
            };
            let shaped = shape_line(text.into(), font_size, &runs, window);
            origin_y + (box_size.height - shaped.ascent - shaped.descent) / 2. + shaped.ascent
        }

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let node_cx = NodeContext::default();
        let font_size = px(16.);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(font_size),
            ..Default::default()
        };
        window.update(|_, window, cx| {
            let superscript = mark_highlight(&TextMark::default().superscript(), &node_cx, cx);
            let body_line_height = plain_line_height(&style, window.rem_size(), window);
            let body_line = shape_line(
                "x".into(),
                font_size,
                &text_runs(1, &style, &[]),
                window,
            );
            let plain_body_baseline = (body_line_height - body_line.ascent - body_line.descent)
                / 2.
                + body_line.ascent;
            let mut check = |text: &str,
                             script: Range<usize>,
                             wrap_of: &str,
                             rows: &[&str],
                             expected_script_fragments: usize| {
                let items = vec![MeasureItem::Text {
                    text: text.into(),
                    links: Arc::default(),
                    highlights: Arc::from([(script, superscript.clone())]),
                }];
                let layout = layout_flow(
                    &items,
                    &[None],
                    &style,
                    Some(WideMonoTextSystem::width_of(wrap_of, BODY, font_size)),
                    window,
                    cx,
                );
                assert_eq!(row_texts(&layout), rows, "{text}");
                assert_eq!(
                    layout.size.height,
                    body_line_height * rows.len() as f32,
                    "{text}: wrapped script must not grow the line box"
                );
                let mut script_fragments = 0;
                for fragment in &layout.fragments {
                    let PositionedFragment::Text {
                        text,
                        font_size,
                        origin,
                        size,
                        highlights,
                        selection_bounds,
                        ..
                    } = fragment
                    else {
                        continue;
                    };
                    let Some((_, highlight)) = highlights
                        .iter()
                        .find(|(_, highlight)| highlight.baseline_shift_em.is_some())
                    else {
                        continue;
                    };
                    if text.trim().is_empty() {
                        continue;
                    }
                    script_fragments += 1;
                    let baseline = glyph_baseline(
                        window,
                        &style,
                        text,
                        *font_size,
                        origin.y,
                        *size,
                        Some(highlight),
                    );
                    let line_baseline = selection_bounds.top() + plain_body_baseline;
                    let shift = highlight
                        .baseline_shift_em
                        .expect("a script highlight carries a baseline shift");
                    assert!(
                        line_baseline - baseline > *font_size * shift / 2.,
                        "{text:?} baseline {baseline:?} must sit above its line body baseline {line_baseline:?}"
                    );
                }
                assert_eq!(
                    script_fragments, expected_script_fragments,
                    "{text}: non-empty script fragments"
                );
            };

            // "aaaa bbbb " fills the line, so "x2" wraps together onto line 2.
            check(
                "aaaa bbbb x2",
                11..12,
                "aaaa bbbb ",
                &["aaaa bbbb ", "x2"],
                1,
            );
            // The break is inside the superscript, after "aaa ".
            check("xaaa bbb", 1..8, "xaaa ", &["xaaa ", "bbb"], 2);
        });
    }

    #[test]
    fn hanging_punctuation_does_not_split_inline_code_element_or_panic_on_cjk() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{Empty, TestApp};

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let style = TextStyle {
            font_family: BODY.into(),
            font_size: AbsoluteLength::Pixels(px(10.)),
            ..Default::default()
        };
        let source = "prefixword_long `. bar_code`与))))))))";
        let items = vec![marked_text(source)];
        let layout = window.update(|_, window, cx| {
            layout_flow(&items, &[None], &style, Some(px(100.)), window, cx)
        });
        let reconstructed: String = layout
            .fragments
            .iter()
            .filter_map(|fragment| match fragment {
                PositionedFragment::Text { text, .. } => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(reconstructed, source.replace('`', ""));
    }
}
