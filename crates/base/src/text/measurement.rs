use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, Global, GlobalElementId,
    InspectorElementId, IntoElement as _, LayoutId, ParentElement as _, Pixels, SharedString,
    StyleRefinement, Styled as _, Window, size,
};

use super::{
    MarkdownExtensions,
    document::document_column,
    node::{DocumentRenderConfig, MeasurementSink, NodeContext},
    state::{ParsedContent, TextViewFormat, parse_content_synchronously},
    text_view::text_view_root,
};
use crate::StyledExt as _;

/// The measured content box of a [`TextView`](super::TextView).
///
/// Values are layout pixels for the window and inherited typography under
/// which [`TextViewMeasurement::measure`] was called, including the view's
/// own padding and borders. Fields are private so measurements can grow
/// without breaking callers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextViewMetrics {
    size: gpui::Size<Pixels>,
    natural_width: Pixels,
}

impl TextViewMetrics {
    /// The view size at the measured width and with unbounded height.
    pub fn size(&self) -> gpui::Size<Pixels> {
        self.size
    }

    /// The width of the view laid out with its max-content width.
    pub fn natural_width(&self) -> Pixels {
        self.natural_width
    }
}

/// A document parsed on the calling thread, ready to seed a [`TextViewState`](super::TextViewState).
///
/// Produced by [`TextViewMeasurement::into_prepared`]. The parsed block tree
/// keeps reference links and footnotes and can be rendered immediately,
/// without waiting for a background parse. Cloning shares the parsed tree; the
/// state seeded from it copies the blocks, so every state gets its own
/// selection and layout state. Cache one rather than measuring again each
/// frame: a view handed a newly measured document compares the two parsed
/// trees, and a new handle copies the blocks.
#[derive(Clone)]
pub struct PreparedText {
    pub(super) format: TextViewFormat,
    pub(super) source: SharedString,
    pub(super) extensions: Arc<MarkdownExtensions>,
    pub(super) parsed: Arc<ParsedContent>,
    /// Distinguishes this prepared document from another with the same source.
    /// Clones share it.
    pub(super) identity: u64,
}

impl PreparedText {
    /// The Markdown or HTML source this document was parsed from.
    pub fn source(&self) -> &str {
        self.source.as_ref()
    }
}

impl std::fmt::Debug for PreparedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedText")
            .field("source_len", &self.source.len())
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

/// The identity of the next [`PreparedText`] built.
static NEXT_PREPARED_IDENTITY: AtomicU64 = AtomicU64::new(1);

/// A synchronous measurement handle for a [`TextView`](super::TextView).
///
/// Creating a handle parses the view's current source on the calling thread,
/// unless a state-backed or prepared view already has a matching parsed
/// document to reuse, and retains reference links and footnotes. A reused
/// document's blocks are copied with fresh runtime state, so measurement
/// leaves the rendered view untouched. Calling [`Self::measure`] lays out the
/// same block tree and inline elements the view renders, but skips selection,
/// focus, hit testing, scrolling, clipping and painting. It does not create or
/// update a [`TextViewState`](super::TextViewState).
///
/// Code block actions are not run: a code block keeps the corner choice (and so
/// the same top padding) without running `code_block_actions`, whose element
/// is positioned absolutely and does not affect the height. Table actions are
/// run, because the row below a table is part of the layout. Custom block and
/// inline renderers, code block highlighting and `image_source` do run, as they
/// decide the layout. These hooks must be pure: measurement may run them once
/// per layout (and a first parse with an empty custom block can need a second,
/// corrective layout pass), so they must not mutate app state or rely on
/// running exactly once. They can tell they are measuring through
/// [`Self::is_measuring`] to skip work only a rendered frame needs. A block
/// plugin that knows its size returns it from
/// [`MarkdownPlugin::measure_block`](super::MarkdownPlugin::measure_block) and
/// an inline renderer sets
/// [`InlineElement::with_size`](super::InlineElement::with_size), so the
/// block's renderer does not have to run. Custom renderers' stateful window
/// registrations, such as keyed element state, happen under measurement's
/// element IDs; the view's own scroll handles are not registered while
/// measuring.
/// An image whose load has not resolved yet measures as it would render in
/// that frame, which can differ once it loads. A source that fails to parse is
/// reported as `Err`; the rendered error box is not measured.
///
/// A handle snapshots the view's source, format, resolved style, layout style
/// and Markdown extensions. Its measure calls read the window's inherited text
/// style, rem size (use `Window::with_rem_size` for a rem override) and theme
/// tokens live, so create a new handle after the source, style, theme or layout
/// style changes.
///
/// Measurement must run during render/prepaint, where GPUI permits root
/// layout. It parses synchronously without the state parser's size limit when
/// it must parse, so avoid measuring very large sources on the UI thread in
/// interactive paths.
pub struct TextViewMeasurement {
    id: ElementId,
    format: TextViewFormat,
    source: SharedString,
    parsed: Arc<ParsedContent>,
    extensions: Arc<MarkdownExtensions>,
    node_config: DocumentRenderConfig,
    layout_style: StyleRefinement,
}

/// Depth of synchronous measurement on this app; see
/// [`TextViewMeasurement::is_measuring`].
struct MeasuringDepth(Rc<Cell<usize>>);

impl Global for MeasuringDepth {}

/// Creates this app's measurement depth up front, so the first measurement
/// does not register a global mid-frame.
pub(super) fn init(cx: &mut App) {
    if !cx.has_global::<MeasuringDepth>() {
        cx.set_global(MeasuringDepth(Rc::default()));
    }
}

impl MeasuringDepth {
    fn depth(cx: &App) -> usize {
        cx.try_global::<Self>().map_or(0, |depth| depth.0.get())
    }

    fn enter(cx: &mut App) -> MeasuringGuard {
        let depth = match cx.try_global::<Self>() {
            Some(depth) => depth.0.clone(),
            None => {
                let depth = Rc::new(Cell::new(0));
                cx.set_global(Self(depth.clone()));
                depth
            }
        };
        depth.set(depth.get() + 1);
        MeasuringGuard(depth)
    }
}

/// Restores the measurement depth when a measurement ends, including by panic.
struct MeasuringGuard(Rc<Cell<usize>>);

impl Drop for MeasuringGuard {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

pub(super) struct TextViewMeasurementConfig {
    pub(super) id: ElementId,
    pub(super) format: TextViewFormat,
    pub(super) source: SharedString,
    pub(super) layout_style: StyleRefinement,
    pub(super) markdown_extensions: Arc<MarkdownExtensions>,
    pub(super) node_config: DocumentRenderConfig,
}

impl TextViewMeasurement {
    /// Whether this app is laying out for a synchronous measurement.
    ///
    /// Render hooks — custom block and inline renderers, table actions,
    /// `image_source`, code block highlighters — run for rendered views and for
    /// measurement alike, and their arguments do not tell the two apart. Read
    /// this to skip work only a rendered frame needs, such as starting a load
    /// or registering state. It is `true` inside [`Self::measure`],
    /// [`Self::measure_height`] and their extensions variants, including a
    /// measurement started from inside another one.
    ///
    /// The flag covers the whole app, so anything else that runs while a
    /// measurement is in progress — including a view rendered as a side effect
    /// of a measurement's render hook — sees it too. Skip only work that a
    /// painted frame needs anyway, never work a real view depends on.
    pub fn is_measuring(cx: &App) -> bool {
        MeasuringDepth::depth(cx) > 0
    }

    pub(super) fn new(config: TextViewMeasurementConfig) -> Result<Self, SharedString> {
        let parsed = Self::parse_document(
            config.format,
            config.source.as_str(),
            config.markdown_extensions.clone(),
        )?;
        Ok(Self::from_parsed(config, parsed))
    }

    fn parse_document(
        format: TextViewFormat,
        source: &str,
        extensions: Arc<MarkdownExtensions>,
    ) -> Result<Arc<ParsedContent>, SharedString> {
        parse_content_synchronously(format, source, extensions).map(Arc::new)
    }

    /// Creates a handle from an already parsed document whose blocks own their
    /// runtime state, as a copy detached from another view's document does.
    pub(super) fn from_parsed(
        config: TextViewMeasurementConfig,
        parsed: Arc<ParsedContent>,
    ) -> Self {
        Self {
            id: config.id,
            format: config.format,
            source: config.source,
            parsed,
            extensions: config.markdown_extensions,
            node_config: config.node_config,
            layout_style: config.layout_style,
        }
    }

    /// Measures a fixed width and the view's max-content width.
    ///
    /// Both layouts use the same parsed document and rendering options; each
    /// lays the document out again, so render hooks run for both. Use
    /// [`Self::measure_height`] when only the height at one width is needed.
    /// Height is unconstrained, so scrolling and `max_lines` clipping on the
    /// source view do not shorten the result. The document keeps the
    /// custom-block emptiness measured at `width`; see [`Self::into_prepared`].
    pub fn measure(&self, width: Pixels, window: &mut Window, cx: &mut App) -> TextViewMetrics {
        self.metrics(width, self.extensions.clone(), window, cx)
    }

    /// Measures only the view height at a fixed width, the value
    /// [`Self::measure`] reports as `size().height`, including the view's own
    /// padding and borders.
    ///
    /// Prefer this during iterative width fitting; [`Self::measure`] also lays
    /// the document out at its natural width, which does not change between
    /// candidates with the same rendering options. The document's custom-block
    /// emptiness is that of this layout, so measuring several widths leaves
    /// the last one's; see [`Self::into_prepared`].
    pub fn measure_height(&self, width: Pixels, window: &mut Window, cx: &mut App) -> Pixels {
        self.fixed_layout(width, self.extensions.clone(), window, cx)
            .height
    }

    /// Measures only the view height with `extensions` for this width. See
    /// [`Self::measure_with_extensions`].
    pub fn measure_height_with_extensions(
        &mut self,
        width: Pixels,
        extensions: Arc<MarkdownExtensions>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Pixels, SharedString> {
        self.prepare_extensions(&extensions)?;
        let size = self.fixed_layout(width, extensions, window, cx);
        Ok(size.height)
    }

    /// Measures using `extensions` for this width, reusing the parsed document
    /// while their parser configuration is unchanged.
    ///
    /// A width-dependent renderer, such as an inline formula capped to the
    /// available line width, must use the same extension handle here as the
    /// final `TextView`. A changed parser configuration parses the source again
    /// and, on success, the handle keeps the new configuration. Parser captures
    /// are only visible through [`MarkdownExtensions::parser_revision`]: give
    /// each distinct parser configuration a distinct revision, or its parsed
    /// document may be reused as if it were unchanged. A failed parse leaves the
    /// handle and its document unchanged.
    pub fn measure_with_extensions(
        &mut self,
        width: Pixels,
        extensions: Arc<MarkdownExtensions>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<TextViewMetrics, SharedString> {
        self.prepare_extensions(&extensions)?;
        Ok(self.metrics(width, extensions, window, cx))
    }

    /// Consumes the handle and returns the document parsed for the current
    /// source and parser configuration.
    ///
    /// Its custom-block emptiness flags are those of the last layout the
    /// handle ran: the fixed-width layout of the measure methods, or the width
    /// last measured with [`Self::measure_height`]. A view rendering the
    /// document corrects a wrong gap on its next frame.
    pub fn into_prepared(self) -> PreparedText {
        PreparedText {
            format: self.format,
            source: self.source,
            extensions: self.extensions,
            parsed: self.parsed,
            identity: NEXT_PREPARED_IDENTITY.fetch_add(1, Ordering::Relaxed),
        }
    }

    fn prepare_extensions(
        &mut self,
        extensions: &Arc<MarkdownExtensions>,
    ) -> Result<(), SharedString> {
        if !self.extensions.has_same_parser_configuration(extensions) {
            self.parsed =
                Self::parse_document(self.format, self.source.as_str(), extensions.clone())?;
        }
        self.extensions = extensions.clone();
        Ok(())
    }

    fn metrics(
        &self,
        width: Pixels,
        extensions: Arc<MarkdownExtensions>,
        window: &mut Window,
        cx: &mut App,
    ) -> TextViewMetrics {
        let size = self.fixed_layout(width, extensions.clone(), window, cx);
        // The natural width is only read, so this layout leaves the measured
        // custom-block emptiness of the fixed width alone.
        let natural = self.layout_root(None, extensions, window, cx, false);
        TextViewMetrics {
            size,
            natural_width: natural.width,
        }
    }

    fn fixed_layout(
        &self,
        width: Pixels,
        extensions: Arc<MarkdownExtensions>,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Size<Pixels> {
        self.layout_root(Some(width.max(Pixels::ZERO)), extensions, window, cx, true)
    }

    /// Lays the view out at `width`, or at its max-content width when `None`.
    /// `record_emptiness` lays out a second time when a custom block's
    /// emptiness changed, and records it on the document's block states.
    fn layout_root(
        &self,
        width: Option<Pixels>,
        extensions: Arc<MarkdownExtensions>,
        window: &mut Window,
        cx: &mut App,
        record_emptiness: bool,
    ) -> gpui::Size<Pixels> {
        // Every render hook below can ask whether it is measuring.
        let _measuring = MeasuringDepth::enter(cx);
        let mut layout_style = self.layout_style.clone();
        // The measured width and natural height replace any outer sizing on
        // the view; padding, borders, gaps and typography still refine layout.
        layout_style.size = Default::default();
        layout_style.min_size = Default::default();
        layout_style.max_size = Default::default();

        let root_id = ElementId::NamedChild(
            Arc::new(self.id.clone()),
            SharedString::from("text-view-measurement"),
        );
        let document_id = ElementId::Name(SharedString::from("text-view-measurement-document"));
        let available = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        // A custom block's gap below depends on whether it laid out empty, which
        // rendering learns in prepaint. Measurement records it on the block
        // states instead, and lays out a second time when that changed.
        let node_cx = self.node_config.to_node_context(extensions);
        let mut measured = gpui::Size::default();
        for pass in 0..2 {
            let sink = Arc::new(MeasurementSink::default());
            let root = text_view_root(root_id.clone(), self.node_config.style.foreground(), cx)
                .refine_style(&layout_style)
                .when_some(width, |this, width| this.w(width))
                .child(MeasuredDocument {
                    id: document_id.clone(),
                    parsed: self.parsed.clone(),
                    node_cx: node_cx.clone(),
                    sink: sink.clone(),
                });
            measured = root
                .into_any_element()
                .layout_as_root(available, window, cx);
            if pass == 1 || !record_emptiness || !sink.update_emptiness(window) {
                break;
            }
        }
        measured
    }
}

struct MeasuredDocument {
    id: ElementId,
    parsed: Arc<ParsedContent>,
    node_cx: NodeContext,
    sink: Arc<MeasurementSink>,
}

impl Element for MeasuredDocument {
    type RequestLayoutState = AnyElement;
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
        let mut node_cx = self.node_cx.clone();
        node_cx.body_font_size = window.text_style().font_size.to_pixels(window.rem_size());
        node_cx.link_refs = self.parsed.link_refs.clone();
        node_cx.measure = Some(self.sink.clone());
        let mut content = document_column()
            .child(self.parsed.document.render_root(None, &node_cx, window, cx))
            .into_any_element();
        let layout_id = content.request_layout(window, cx);
        (layout_id, content)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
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
