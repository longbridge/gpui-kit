use std::sync::Arc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement as _, LayoutId, ParentElement as _, Pixels, SharedString, Size,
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

pub(super) struct MeasurementConfig {
    pub(super) id: ElementId,
    pub(super) format: TextViewFormat,
    pub(super) source: SharedString,
    pub(super) layout_style: StyleRefinement,
    pub(super) markdown_extensions: Arc<MarkdownExtensions>,
    pub(super) node_config: DocumentRenderConfig,
}

/// Lays the view's document out at `width` with unbounded height.
pub(super) fn measure_layout(
    config: MeasurementConfig,
    width: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> Result<Size<Pixels>, SharedString> {
    let parsed = Arc::new(parse_content_synchronously(
        config.format,
        config.source.as_str(),
        config.markdown_extensions.clone(),
    )?);
    let mut layout_style = config.layout_style.clone();
    // Keep padding, borders and typography; replace outer sizing with the measured box.
    layout_style.size = Default::default();
    layout_style.min_size = Default::default();
    layout_style.max_size = Default::default();

    let root_id = ElementId::NamedChild(
        Arc::new(config.id.clone()),
        SharedString::from("text-view-measurement"),
    );
    let document_id = ElementId::Name(SharedString::from("text-view-measurement-document"));
    let available = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
    let node_cx = config
        .node_config
        .to_node_context(config.markdown_extensions);
    let width = width.max(Pixels::ZERO);
    let mut measured = Size::default();
    // Custom blocks learn emptiness during layout; rerun once if a gap changed.
    for pass in 0..2 {
        let sink = Arc::new(MeasurementSink::default());
        let root = text_view_root(root_id.clone(), config.node_config.style.foreground(), cx)
            .refine_style(&layout_style)
            .w(width)
            .child(MeasuredDocument {
                id: document_id.clone(),
                parsed: parsed.clone(),
                node_cx: node_cx.clone(),
                sink: sink.clone(),
            });
        measured = root
            .into_any_element()
            .layout_as_root(available, window, cx);
        if pass == 1 || !sink.update_emptiness(window) {
            break;
        }
    }
    Ok(measured)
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
