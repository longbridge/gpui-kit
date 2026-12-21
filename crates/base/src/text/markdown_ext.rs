use std::{
    any::{Any, TypeId},
    collections::HashMap,
    fmt,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui::{AnyElement, App, Div, IntoElement, Pixels, SharedString, TextStyle, Window};
use markdown::{ParseOptions, mdast};

use super::{InlineElement, InlineRenderContext};
use crate::text::node::Span;

static MARKDOWN_EXTENSIONS_REVISION: AtomicU64 = AtomicU64::new(1);

/// Re-export of the Markdown AST types used by custom parsers.
pub use markdown::mdast as markdown_ast;

/// Type for a custom Markdown block parser.
///
/// Parsers run during Markdown AST conversion, often on a background task. They
/// must not depend on [`Window`] or [`App`]; return parsed, reusable data in a
/// [`MarkdownNode`] and render it later with a block renderer.
pub type MarkdownBlockParserFn =
    dyn for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode> + Send + Sync;

/// Type for a custom Markdown block renderer.
pub type MarkdownBlockRenderFn =
    dyn Fn(&MarkdownNode, &mut Window, &mut App) -> AnyElement + Send + Sync;

/// Produces the height a custom block lays out to, without rendering it; see
/// [`MarkdownPlugin::measure_block`].
type MarkdownBlockMeasureFn =
    dyn Fn(&MarkdownNode, &BlockMeasureContext<'_>) -> Option<Pixels> + Send + Sync;

/// Builds the container of a [block surface](MarkdownExtensions::block_surface).
pub type BlockSurfaceRenderFn = dyn Fn(&mut Window, &mut App) -> Div + Send + Sync;

/// Parser for a single inline AST node; follows the block parser contract.
type MarkdownInlineParserFn = MarkdownBlockParserFn;

/// Produces a native GPUI inline element, or `None` for atomic text fallback.
/// Read prepared resources here; start asynchronous work outside rendering.
type MarkdownInlineRenderFn = dyn Fn(&MarkdownNode, &InlineRenderContext, &mut Window, &mut App) -> Option<InlineElement>
    + Send
    + Sync;

/// A reusable Markdown extension that parses and renders one custom node.
pub trait MarkdownPlugin: Send + Sync + 'static {
    /// Whether this plugin produces block-level nodes.
    ///
    /// Plugins are inline by default. Block plugins should return `true`.
    fn is_block(&self) -> bool {
        false
    }

    /// Stable name for nodes produced by this plugin.
    fn name(&self) -> &str;

    /// Convert an mdast node into a custom Markdown node.
    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode>;

    /// Render a custom Markdown node produced by this plugin.
    fn render(&self, node: &MarkdownNode, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        node.as_text().to_string()
    }

    /// The block's height when the plugin knows it without rendering the block.
    ///
    /// Called instead of [`Self::render`] while a view measures its layout
    /// synchronously (see [`TextViewMeasurement`](super::TextViewMeasurement),
    /// where [`TextViewMeasurement::is_measuring`](super::TextViewMeasurement::is_measuring)
    /// answers `true`). Measurement reserves that height for the block, which
    /// fills the width of its row, so a hint must be the height `render` lays
    /// out at that width. Return `None` (the default) when the height depends
    /// on the available width or on something only `render` knows. A zero
    /// height marks the block empty, which drops the gap below it, as a block
    /// that renders nothing does. A negative or non-finite height is ignored
    /// and the block is rendered and measured instead.
    fn measure_block(
        &self,
        _node: &MarkdownNode,
        _context: &BlockMeasureContext<'_>,
    ) -> Option<Pixels> {
        None
    }

    /// Render an inline node using the existing `render` implementation.
    /// Override this only when inherited layout context or an explicit baseline is needed.
    fn render_inline(
        &self,
        node: &MarkdownNode,
        _context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        Some(InlineElement::new(self.render(node, window, cx)))
    }
}

/// Context passed to custom Markdown parsers.
pub struct MarkdownParseContext<'a> {
    source: &'a str,
    offset: usize,
}

/// Read-only context passed to [`MarkdownPlugin::measure_block`].
///
/// It is built only while a view measures its layout synchronously, and holds
/// no window, so a plugin can read the typography it renders under and the
/// application's theme without registering element state or starting work.
pub struct BlockMeasureContext<'a> {
    text_style: TextStyle,
    font_size: Pixels,
    line_height: Pixels,
    rem_size: Pixels,
    app: &'a App,
}

impl<'a> BlockMeasureContext<'a> {
    pub(crate) fn new(window: &Window, app: &'a App) -> Self {
        let text_style = window.text_style();
        let rem_size = window.rem_size();
        let font_size = text_style.font_size.to_pixels(rem_size);
        let line_height = text_style.line_height_in_pixels(rem_size);
        Self {
            text_style,
            font_size,
            line_height,
            rem_size,
            app,
        }
    }

    /// Inherited text style at the block's position.
    pub fn text_style(&self) -> &TextStyle {
        &self.text_style
    }

    /// Font size of the surrounding body text, in logical pixels.
    pub fn font_size(&self) -> Pixels {
        self.font_size
    }

    /// Line height of the surrounding body text, in logical pixels.
    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    /// Root font size, for resolving rem-relative lengths.
    pub fn rem_size(&self) -> Pixels {
        self.rem_size
    }

    /// The application, for reading theme tokens and other globals.
    pub fn app(&self) -> &'a App {
        self.app
    }
}

impl<'a> MarkdownParseContext<'a> {
    pub(crate) fn new(source: &'a str, offset: usize) -> Self {
        Self { source, offset }
    }

    /// Source text for the Markdown fragment currently being parsed.
    pub fn source(&self) -> &'a str {
        self.source
    }

    /// Byte offset of `source` in the full document when parsing an appended
    /// fragment.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Source slice for a specific mdast node.
    pub fn node_source(&self, node: &mdast::Node) -> Option<&'a str> {
        let position = node.position()?;
        self.source.get(position.start.offset..position.end.offset)
    }
}

/// A custom Markdown node produced by [`MarkdownExtensions`].
#[derive(Clone)]
pub struct MarkdownNode {
    name: SharedString,
    text: SharedString,
    /// Whether the plugin set the text, so an empty one stays empty instead
    /// of falling back to the node's source.
    text_set: bool,
    markdown: SharedString,
    accessibility_label: Option<SharedString>,
    data: Arc<dyn Any + Send + Sync>,
    pub(crate) span: Option<Span>,
}

impl MarkdownNode {
    /// Create a custom Markdown node with a stable name and typed data.
    pub fn new<T>(name: impl Into<SharedString>, data: T) -> Self
    where
        T: Any + Send + Sync + 'static,
    {
        Self {
            name: name.into(),
            text: SharedString::default(),
            text_set: false,
            markdown: SharedString::default(),
            accessibility_label: None,
            data: Arc::new(data),
            span: None,
        }
    }

    /// Stable name for this custom node.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Text representation of this custom node.
    pub fn as_text(&self) -> &str {
        &self.text
    }

    /// Markdown representation of this custom node.
    pub fn as_markdown(&self) -> &str {
        &self.markdown
    }

    /// Full-document UTF-8 source byte range, including syntax delimiters.
    pub fn source_range(&self) -> Option<Range<usize>> {
        self.span.map(|span| span.start..span.end)
    }

    /// Name exposed to accessibility clients, defaulting to the plain text.
    pub fn accessibility_name(&self) -> &str {
        self.accessibility_label.as_deref().unwrap_or(&self.text)
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.accessibility_label = (!label.is_empty()).then_some(label);
        self
    }

    /// Plain text, sharing this node's buffer.
    ///
    /// The inline flow rebuilds its items every frame and holds text by value,
    /// so going through [`Self::as_text`] would allocate a `String` per object
    /// per frame.
    pub(crate) fn shared_text(&self) -> SharedString {
        self.text.clone()
    }

    /// Accessible name, sharing this node's buffer. Defaults to the plain text.
    pub(crate) fn shared_accessibility_name(&self) -> SharedString {
        self.accessibility_label
            .clone()
            .unwrap_or_else(|| self.text.clone())
    }

    pub(crate) fn with_inline_source(mut self, source: &str) -> Self {
        if !self.text_set {
            self.text = source.to_string().into();
        }
        if self.markdown.is_empty() {
            self.markdown = source.to_string().into();
        }
        self
    }

    /// Set the text representation of this custom node. Without one, an
    /// inline node takes its Markdown source. An empty text marks an inline
    /// node that copies nothing, such as a marker drawn after the words: it
    /// takes no part in a text selection.
    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = text.into();
        self.text_set = true;
        self
    }

    /// Set the Markdown representation of this custom node.
    pub fn markdown(mut self, markdown: impl Into<SharedString>) -> Self {
        self.markdown = markdown.into();
        self
    }

    /// Read typed data.
    pub fn data<T>(&self) -> Option<&T>
    where
        T: Any + Send + Sync + 'static,
    {
        self.data.downcast_ref()
    }

    pub(crate) fn set_span(&mut self, span: Option<Span>) {
        self.span = span;
    }

    pub(crate) fn to_markdown(&self) -> String {
        if self.markdown.is_empty() {
            self.text.to_string()
        } else {
            self.markdown.to_string()
        }
    }
}

impl fmt::Debug for MarkdownNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MarkdownNode")
            .field("name", &self.name)
            .field("text", &self.text)
            .field("markdown", &self.markdown)
            .field("span", &self.span)
            .finish_non_exhaustive()
    }
}

impl PartialEq for MarkdownNode {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.text == other.text
            && self.markdown == other.markdown
            && self.accessibility_label == other.accessibility_label
            && self.span == other.span
    }
}

/// Registry for custom Markdown parsing and rendering.
#[derive(Clone, Default)]
pub struct MarkdownExtensions {
    enable_mdx: bool,
    enable_frontmatter: bool,
    disable_raw_html: bool,
    block_parsers: Vec<Arc<MarkdownBlockParserFn>>,
    block_parser_types: Vec<TypeId>,
    block_renderers: HashMap<SharedString, Arc<MarkdownBlockRenderFn>>,
    block_measures: HashMap<SharedString, Arc<MarkdownBlockMeasureFn>>,
    inline_parsers: Vec<Arc<MarkdownInlineParserFn>>,
    inline_parser_types: Vec<TypeId>,
    inline_renderers: HashMap<SharedString, Arc<MarkdownInlineRenderFn>>,
    block_surfaces: HashMap<SharedString, Arc<BlockSurfaceRenderFn>>,
    revision: u64,
    parser_revision: u64,
}

/// Whether two maps hold the same keys.
fn same_keys<K: std::hash::Hash + Eq, V, W>(a: &HashMap<K, V>, b: &HashMap<K, W>) -> bool {
    a.len() == b.len() && a.keys().all(|key| b.contains_key(key))
}

impl MarkdownExtensions {
    /// Identifies the parser configuration for document reuse.
    ///
    /// Defaults to `0`. Registration shape (feature flags, parser and renderer
    /// counts, renderer and surface names) and the registered parser types
    /// (each [`MarkdownPlugin`]'s own type, or a closure's type) are compared
    /// as well. Captured state cannot be inspected: set this to a distinct
    /// value whenever the state a parser or plugin captures changes, or
    /// document reuse can treat the two handles as equivalent and keep the old
    /// parsed tree. Reuse the same value for equivalent registrations rebuilt
    /// during rendering so they retain the parsed document. Renderer-only
    /// changes do not need a new value.
    pub fn parser_revision(mut self, revision: u64) -> Self {
        self.parser_revision = revision;
        self.bump_revision();
        self
    }

    /// Enable YAML frontmatter parsing.
    ///
    /// Frontmatter is disabled by default because it is not part of CommonMark
    /// or GFM. Register a block parser or [`MarkdownPlugin`] to render the
    /// resulting [`mdast::Node::Yaml`] node.
    pub fn frontmatter(mut self) -> Self {
        self.enable_frontmatter = true;
        self.bump_revision();
        self
    }

    /// Enable MDX JSX/expression constructs.
    ///
    /// This disables raw HTML constructs because `markdown-rs` gives HTML
    /// priority over MDX when both are enabled.
    pub fn mdx(mut self) -> Self {
        self.enable_mdx = true;
        self.bump_revision();
        self
    }

    /// Set whether raw HTML in Markdown is parsed as HTML (the default).
    ///
    /// When `false`, CommonMark's HTML blocks and inline tags are not
    /// recognized, so a `<b>` or an `<img>` in the source shows as the text
    /// it is written as, and nothing is loaded from it. Use this for Markdown
    /// from a source that must not render HTML. Autolinks such as
    /// `<https://example.com>` are not HTML and still render as links.
    pub fn raw_html(mut self, enabled: bool) -> Self {
        self.disable_raw_html = !enabled;
        self.bump_revision();
        self
    }

    /// Register a parser for block-level Markdown AST nodes.
    pub fn block_parser<F>(mut self, parser: F) -> Self
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.push_block_parser(parser);
        self
    }

    /// Register a renderer for a custom block node name.
    pub fn block_renderer<F, E>(mut self, name: impl Into<SharedString>, renderer: F) -> Self
    where
        F: Fn(&MarkdownNode, &mut Window, &mut App) -> E + Send + Sync + 'static,
        E: IntoElement,
    {
        self.push_block_renderer(name, renderer);
        self
    }

    /// Draw a top-level blockquote that opens with the marker `[!name]` inside
    /// a container.
    ///
    /// ```markdown
    /// > [!summary]
    /// > Blocks of any kind, as many as you like.
    /// >
    /// > - They stay part of the document.
    /// ```
    ///
    /// This is the syntax of GitHub alerts, with names of your own, and other
    /// renderers show it as a blockquote. Names match ASCII-case-insensitively,
    /// so `[!NOTE]` opens a surface registered as `note`. The marker is alone on
    /// the first line, and is not document text; the lines after it are the
    /// first paragraph.
    ///
    /// `render` runs each time the document renders and returns the container
    /// with its background, shape, padding and text style, and any children to
    /// show before the blocks, such as an icon and a title. The blocks are
    /// appended to it and bring the view's paragraph gap, so a `gap` on the
    /// container adds to that. Read theme colors in `render`, so a theme change
    /// needs no new parse. What the container shows itself is not document text.
    /// Unless the container sets a width, it takes the row's.
    ///
    /// The blocks remain the document's: selection, range highlights and
    /// reveals go across and inside the container, and
    /// [`rendered_text`](super::TextViewState::rendered_text) has them without
    /// the marker. A select-all copies the source verbatim. A partial source
    /// copy is quoted under the marker line, as a blockquote's is quoted.
    ///
    /// Only a blockquote at the top level of a Markdown view, with a registered
    /// name, is a surface. A nested one stays a blockquote, and so does one with
    /// text after the marker on its line, such as Obsidian's `> [!note] Title`:
    /// the container shows its own title. Surfaces do not nest. The marker is
    /// markup, so escape text you don't control, as with any other Markdown.
    ///
    /// A surface is one row of a scrollable view, so keep it to what fits a few
    /// screens. While it is the last block of a streaming view, each append
    /// parses and measures all of it again, so streaming one costs time
    /// quadratic in its length. Until its marker line is complete, it shows as
    /// a blockquote.
    pub fn block_surface<F>(mut self, name: impl Into<SharedString>, render: F) -> Self
    where
        F: Fn(&mut Window, &mut App) -> Div + Send + Sync + 'static,
    {
        let name = name.into();
        let name = if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            name.to_ascii_lowercase().into()
        } else {
            name
        };
        self.block_surfaces.insert(name, Arc::new(render));
        self.bump_revision();
        self
    }

    /// Apply a reusable Markdown plugin.
    pub fn plugin<P>(self, plugin: P) -> Self
    where
        P: MarkdownPlugin,
    {
        let plugin = Arc::new(plugin);
        let name = SharedString::from(plugin.name().to_string());
        let parser = plugin.clone();
        let measurer = plugin.clone();
        let renderer = plugin;

        if parser.is_block() {
            let mut extensions = self;
            extensions
                .push_block_parser_typed(move |node, cx| parser.parse(node, cx), TypeId::of::<P>());
            extensions.push_block_renderer(name.clone(), move |node, window, cx| {
                renderer.render(node, window, cx).into_any_element()
            });
            extensions.block_measures.insert(
                name,
                Arc::new(move |node, context| measurer.measure_block(node, context)),
            );
            extensions
        } else {
            let mut extensions = self;
            extensions.push_inline_parser_typed(
                move |node, cx| parser.parse(node, cx),
                TypeId::of::<P>(),
            );
            extensions.inline_renderers.insert(
                name,
                Arc::new(move |node, context, window, cx| {
                    renderer.render_inline(node, context, window, cx)
                }),
            );
            extensions
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether replacing these extension handles can change the parsed tree.
    ///
    /// Render methods commonly rebuild equivalent plugin closures every frame.
    /// Their globally unique revisions differ, but the parser shape remains
    /// stable; render handles may be refreshed without reparsing the document.
    /// When both handles use the default `parser_revision` (`0`), the type of
    /// each registered parser — a [`MarkdownPlugin`]'s own type, or a closure's
    /// type — is compared too, so registering a different parser or plugin type
    /// reparses. Captured state that changes within the same type or closure
    /// expression is invisible here and needs a distinct
    /// [`Self::parser_revision`].
    pub(crate) fn has_same_parser_configuration(&self, other: &Self) -> bool {
        self.parser_revision == other.parser_revision
            && (self.parser_revision != 0
                || (self.block_parser_types == other.block_parser_types
                    && self.inline_parser_types == other.inline_parser_types))
            && self.enable_mdx == other.enable_mdx
            && self.enable_frontmatter == other.enable_frontmatter
            && self.disable_raw_html == other.disable_raw_html
            && self.block_parsers.len() == other.block_parsers.len()
            && self.inline_parsers.len() == other.inline_parsers.len()
            && same_keys(&self.block_renderers, &other.block_renderers)
            && same_keys(&self.inline_renderers, &other.inline_renderers)
            && same_keys(&self.block_surfaces, &other.block_surfaces)
    }

    pub(crate) fn push_block_parser<F>(&mut self, parser: F)
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.push_block_parser_typed(parser, TypeId::of::<F>());
    }

    /// Registers a block parser under `parser_type`: a closure's own type, or
    /// the type of the [`MarkdownPlugin`] that wraps it.
    fn push_block_parser_typed<F>(&mut self, parser: F, parser_type: TypeId)
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.block_parsers.push(Arc::new(parser));
        self.block_parser_types.push(parser_type);
        self.bump_revision();
    }

    fn push_inline_parser_typed<F>(&mut self, parser: F, parser_type: TypeId)
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.inline_parsers.push(Arc::new(parser));
        self.inline_parser_types.push(parser_type);
        self.bump_revision();
    }

    pub(crate) fn push_block_renderer<F, E>(&mut self, name: impl Into<SharedString>, renderer: F)
    where
        F: Fn(&MarkdownNode, &mut Window, &mut App) -> E + Send + Sync + 'static,
        E: IntoElement,
    {
        self.block_renderers.insert(
            name.into(),
            Arc::new(move |node, window, cx| renderer(node, window, cx).into_any_element()),
        );
        self.bump_revision();
    }

    pub(crate) fn parse_options(&self) -> ParseOptions {
        let mut options = ParseOptions::gfm();
        options.constructs.frontmatter = self.enable_frontmatter;
        options.constructs.math_text = true;
        // Both fences or neither: with only `math_text` on, the inline
        // construct swallows a `$$` block, so a block plugin matching
        // `Node::Math` never fires and the formula renders inline.
        options.constructs.math_flow = true;
        if self.disable_raw_html {
            options.constructs.html_flow = false;
            options.constructs.html_text = false;
        }
        if self.enable_mdx {
            options.constructs.html_flow = false;
            options.constructs.html_text = false;
            options.constructs.mdx_expression_flow = true;
            options.constructs.mdx_expression_text = true;
            options.constructs.mdx_jsx_flow = true;
            options.constructs.mdx_jsx_text = true;
        }
        options
    }

    pub(crate) fn has_block_surfaces(&self) -> bool {
        !self.block_surfaces.is_empty()
    }

    /// The registered name that `written` matches, ignoring ASCII case.
    pub(crate) fn block_surface_name(&self, written: &str) -> Option<SharedString> {
        let name = if written.bytes().any(|byte| byte.is_ascii_uppercase()) {
            self.block_surfaces
                .get_key_value(written.to_ascii_lowercase().as_str())
        } else {
            self.block_surfaces.get_key_value(written)
        };
        name.map(|(name, _)| name.clone())
    }

    pub(crate) fn render_block_surface(
        &self,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Div> {
        self.block_surfaces
            .get(name)
            .map(|render| render(window, cx))
    }

    pub(crate) fn parse_block(
        &self,
        node: &mdast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        for parser in &self.block_parsers {
            if let Some(node) = parser(node, cx) {
                return Some(node);
            }
        }
        None
    }

    pub(crate) fn parse_inline(
        &self,
        node: &mdast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        self.inline_parsers
            .iter()
            .find_map(|parser| parser(node, cx))
    }

    pub(crate) fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        self.inline_renderers
            .get(node.name())
            .and_then(|render| render(node, context, window, cx))
    }

    pub(crate) fn render_block(
        &self,
        node: &MarkdownNode,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.block_renderers
            .get(node.name())
            .map(|render| render(node, window, cx))
    }

    /// The block's height when its plugin knows it without rendering; see
    /// [`MarkdownPlugin::measure_block`].
    pub(crate) fn measure_block(
        &self,
        node: &MarkdownNode,
        context: &BlockMeasureContext<'_>,
    ) -> Option<Pixels> {
        self.block_measures
            .get(node.name())
            .and_then(|measure| measure(node, context))
    }

    fn bump_revision(&mut self) {
        self.revision = MARKDOWN_EXTENSIONS_REVISION.fetch_add(1, Ordering::Relaxed);
    }
}

/// Test fixture that exercises the same plugin registration path as applications.
#[cfg(test)]
pub(super) struct TestInlinePlugin {
    name: &'static str,
    parser: Option<Arc<MarkdownInlineParserFn>>,
    renderer: Option<Arc<MarkdownInlineRenderFn>>,
}

#[cfg(test)]
impl TestInlinePlugin {
    pub(super) fn new(name: &'static str) -> Self {
        Self {
            name,
            parser: None,
            renderer: None,
        }
    }

    pub(super) fn parse_with<F>(mut self, parser: F) -> Self
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.parser = Some(Arc::new(parser));
        self
    }

    pub(super) fn render_with<F>(mut self, renderer: F) -> Self
    where
        F: Fn(&MarkdownNode, &InlineRenderContext, &mut Window, &mut App) -> Option<InlineElement>
            + Send
            + Sync
            + 'static,
    {
        self.renderer = Some(Arc::new(renderer));
        self
    }
}

#[cfg(test)]
impl MarkdownPlugin for TestInlinePlugin {
    fn name(&self) -> &str {
        self.name
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        self.parser.as_ref().and_then(|parse| parse(node, cx))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        self.renderer
            .as_ref()
            .and_then(|render| render(node, context, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FirstPlugin;

    impl MarkdownPlugin for FirstPlugin {
        fn is_block(&self) -> bool {
            true
        }

        fn name(&self) -> &str {
            "same-name"
        }

        fn parse(
            &self,
            _node: &mdast::Node,
            _cx: &MarkdownParseContext<'_>,
        ) -> Option<MarkdownNode> {
            None
        }
    }

    struct SecondPlugin;

    impl MarkdownPlugin for SecondPlugin {
        fn is_block(&self) -> bool {
            true
        }

        fn name(&self) -> &str {
            "same-name"
        }

        fn parse(
            &self,
            _node: &mdast::Node,
            _cx: &MarkdownParseContext<'_>,
        ) -> Option<MarkdownNode> {
            None
        }
    }

    #[test]
    fn plugin_types_are_part_of_the_parser_configuration() {
        let first = MarkdownExtensions::default().plugin(FirstPlugin);
        let second = MarkdownExtensions::default().plugin(SecondPlugin);
        assert!(!first.has_same_parser_configuration(&second));
        assert!(first.has_same_parser_configuration(&first.clone()));
    }

    #[test]
    fn different_parser_registrations_need_distinct_parser_revisions() {
        let first = MarkdownExtensions::default().block_parser(|_, _| None);
        let second = MarkdownExtensions::default().block_parser(|_, _| None);
        assert!(!first.has_same_parser_configuration(&second));

        let reused = first.clone();
        assert!(first.has_same_parser_configuration(&reused));

        let pinned_first = MarkdownExtensions::default()
            .parser_revision(7)
            .block_parser(|_, _| None);
        let pinned_second = MarkdownExtensions::default()
            .parser_revision(7)
            .block_parser(|_, _| None);
        assert!(pinned_first.has_same_parser_configuration(&pinned_second));
    }
}
