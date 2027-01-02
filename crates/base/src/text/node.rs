use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
};

use gpui::{
    AnyElement, App, Axis, Bounds, DefiniteLength, Div, Element, ElementId, FontStyle, FontWeight,
    GlobalElementId, HighlightStyle, Hsla, Image, ImageFormat, ImageSource, InspectorElementId,
    InteractiveElement as _, IntoElement, IsZero as _, LayoutId, Overflow, ParentElement, Pixels,
    Point, Refineable as _, Rems, ScrollHandle, SharedString, SharedUri,
    StatefulInteractiveElement, StyleRefinement, Styled, TextAlign, TextStyleRefinement,
    WhiteSpace, Window, div, img, prelude::FluentBuilder as _, px, relative, rems,
};
use markdown::mdast;

use crate::{
    GlobalState, ScrollableMask, Scrollbar, StyledExt, h_flex,
    scrollable_mask::horizontal_scroll_area,
    text::{
        CodeBlockActionsFn, CodeBlockHighlighterFn, Link, LinkClickHandlerFn, LinkFn,
        MarkdownExtensions, MarkdownNode, TableActionsFn, TaskToggleEvent, TaskToggleHandlerFn,
        document::{NodeRenderOptions, PrevBlock, flow_position},
        inline::{
            Inline, InlineHighlight, InlineState, code_insets, combine_highlights, fade_highlights,
            foreground_highlights, point_in_text_selection, text_runs, text_size_ranges,
        },
        inline_flow::{InlineFlow, InlineFlowItem, slice_ranges},
        range_highlight::{RangeHighlightFrame, RangePaint, RevealAt, RevealRequest},
        stream_fade::{StreamFadeFrame, TextLeafKey},
    },
    theme::ActiveTheme as _,
};

use super::{
    ImageSourceFn, SelectionFormat, TextViewStyle,
    utils::{data_url_image, list_item_prefix, ordered_list_ordinal},
};

const CHECK_SVG_LIGHT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="m3.25 8.25 3 3 6.5-7" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
const CHECK_SVG_DARK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="m3.25 8.25 3 3 6.5-7" stroke="black" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;

/// The block-level nodes.
///
/// This is the document tree TextView renders. Together with
/// [`editor_host`](super::editor_host) it is also the hand-over type for
/// external editors: they build the tree, render it with
/// [`BlockNode::render`] and read geometry back per leaf.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum BlockNode {
    /// Something like a Div container in HTML.
    Root {
        children: Vec<BlockNode>,
        /// The `align` of an HTML block (`<p align="center">`), which lines
        /// up the text inside it. `None` keeps the surrounding alignment.
        align: Option<TextAlign>,
        /// Whether its children are indented, as an HTML `<dd>` is.
        indent: bool,
        span: Option<Span>,
    },
    Paragraph(Paragraph),
    Heading {
        level: u8,
        children: Paragraph,
        span: Option<Span>,
    },
    Blockquote {
        children: Vec<BlockNode>,
        span: Option<Span>,
    },
    /// A blockquote opening with the marker of a
    /// [block surface](super::MarkdownExtensions::block_surface), drawn inside
    /// the container registered for `name`.
    ///
    /// Its text, selection, highlights and reveals are its children's, which
    /// leave out the marker line.
    Surface {
        /// The name it is registered under, in ASCII lowercase.
        name: SharedString,
        children: Vec<BlockNode>,
        /// The source of the whole blockquote, marker included.
        span: Option<Span>,
    },
    List {
        /// Only contains ListItem, others will be ignored
        children: Vec<BlockNode>,
        ordered: bool,
        /// The first ordinal for an ordered list. HTML lists leave this unset.
        start: Option<u32>,
        span: Option<Span>,
    },
    ListItem {
        children: Vec<BlockNode>,
        spread: bool,
        /// Whether the list item is checked, if None, it's not a checkbox
        checked: Option<bool>,
        /// The source of a Markdown task item's `[ ]` / `[x]` marker.
        task_marker: Option<Span>,
        span: Option<Span>,
    },
    CodeBlock(CodeBlock),
    /// A custom Markdown node produced by [`MarkdownExtensions`].
    Custom {
        node: MarkdownNode,
        state: BlockState,
    },
    Table(Table),
    Break {
        html: bool,
        span: Option<Span>,
    },
    HorizontalRule {
        span: Option<Span>,
    },
    /// Use for to_markdown get raw definition
    Definition {
        identifier: SharedString,
        url: SharedString,
        title: Option<SharedString>,
        span: Option<Span>,
    },
    Unknown,
}

/// Retained block interaction state, shared with its rendered element.
///
/// Opaque: build one with `BlockState::default()` for a
/// [`BlockNode::Custom`].
#[derive(Debug, Clone, Default)]
pub struct BlockState {
    // None is unobserved, allowing virtualized copy to include enclosed blocks.
    selection: Arc<Mutex<Option<BlockSelection>>>,
    /// Whether the plugin drew nothing (zero height) when last laid out. An
    /// empty block takes no gap below it, like `display: none` in a browser.
    empty: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockSelection {
    Empty,
    Full,
}

impl BlockState {
    fn is_empty(&self) -> bool {
        self.empty.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Records whether the block drew nothing; returns `true` when that changed.
    fn set_empty(&self, empty: bool) -> bool {
        self.empty.swap(empty, std::sync::atomic::Ordering::Relaxed) != empty
    }

    fn selection(&self) -> Option<BlockSelection> {
        self.selection.lock().ok().and_then(|selection| *selection)
    }

    fn set_selection(&self, value: Option<BlockSelection>) {
        if let Ok(mut selection) = self.selection.lock() {
            *selection = value;
        }
    }

    fn is_selected(&self) -> bool {
        self.selection() == Some(BlockSelection::Full)
    }

    fn has_selection_observation(&self) -> bool {
        self.selection().is_some()
    }

    fn clear_selection(&self) {
        self.set_selection(None);
    }

    /// The address of the selection this state shares with its clones, which
    /// tells the block that painted a projection.
    pub(super) fn key(&self) -> usize {
        Arc::as_ptr(&self.selection) as *const () as usize
    }
}

impl PartialEq for BlockState {
    fn eq(&self, _: &Self) -> bool {
        // Runtime selection does not change parsed document identity.
        true
    }
}

pub(super) struct CustomBlockSelectionProjection {
    state: BlockState,
    bounds: Bounds<Pixels>,
}

impl CustomBlockSelectionProjection {
    /// The block's [`BlockState::key`].
    pub(super) fn key(&self) -> usize {
        self.state.key()
    }

    pub(super) fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    pub(super) fn project(&self, start: Point<Pixels>, end: Point<Pixels>) {
        self.state
            .set_selection(custom_block_selection(self.bounds, start, end));
    }

    pub(super) fn deselect(&self) {
        self.state.set_selection(None);
    }
}

fn custom_block_selection(
    bounds: Bounds<Pixels>,
    start: Point<Pixels>,
    end: Point<Pixels>,
) -> Option<BlockSelection> {
    if bounds.size.width <= Pixels::ZERO
        || bounds.size.height <= Pixels::ZERO
        || bounds.bottom() <= start.y.min(end.y)
        || bounds.top() > start.y.max(end.y)
    {
        return None;
    }
    Some(if custom_block_is_selected(bounds, start, end) {
        BlockSelection::Full
    } else {
        BlockSelection::Empty
    })
}

/// A table cell, laid out as its content. Text painted inside it knows its
/// cell, so a drag that starts in the cell selects only in that cell.
struct TableCellElement(AnyElement);

impl Element for TableCellElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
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
    ) -> (LayoutId, ()) {
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // Prepaint runs for the whole window before any text paints, so the
        // cell that holds the anchor is known to all text, in every view.
        if let Some(view) = GlobalState::global(cx).text_view_state() {
            view.read(cx)
                .selection_adapter
                .record_table_cell(bounds, cx);
        }
        GlobalState::global(cx).push_table_cell(bounds);
        self.0.prepaint(window, cx);
        GlobalState::global(cx).pop_table_cell();
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        GlobalState::global(cx).push_table_cell(bounds);
        self.0.paint(window, cx);
        GlobalState::global(cx).pop_table_cell();
    }
}

/// Observe the plugin's own bounds without changing its layout or listeners.
struct CustomBlockElement {
    content: AnyElement,
    state: BlockState,
    /// A pending reveal of this block, when it is inside a block surface and
    /// so has no row of its own to scroll to.
    reveal: Option<RevealAt>,
    /// Records this block's layout so synchronous measurement can tell whether
    /// a zero-height block has to drop its gap below.
    measure_sink: Option<Arc<MeasurementSink>>,
}

impl Element for CustomBlockElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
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
    ) -> (LayoutId, ()) {
        let layout_id = self.content.request_layout(window, cx);
        if let Some(sink) = &self.measure_sink {
            sink.record_layout(self.state.clone(), layout_id);
        }
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.content.prepaint(window, cx);
        // The gap below the block is chosen when it renders, so a change in
        // emptiness is applied on the next frame.
        if self.state.set_empty(bounds.size.height <= Pixels::ZERO) {
            window.refresh();
        }
        if let Some(reveal) = &self.reveal {
            // A list scrolls to its edge, which layout may miss by a fraction of
            // a pixel.
            let slack = px(0.5);
            let view = window.content_mask().bounds;
            let inside =
                bounds.top() >= view.top() - slack && bounds.bottom() <= view.bottom() + slack;
            // A block taller than the view has no place to scroll to where it
            // fits, and asking from each edge in turn would never settle.
            let fills =
                bounds.top() <= view.top() + slack && bounds.bottom() >= view.bottom() - slack;
            let visible = inside || fills;
            if !visible {
                window.request_autoscroll(bounds);
            }
            reveal.report(bounds, visible);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = GlobalState::global(cx).text_view_state();
        let selection = view.as_ref().and_then(|view| {
            let state = view.read(cx);
            if !state.is_selectable() {
                return None;
            }
            if state.is_all_selected() {
                return Some(BlockSelection::Full);
            }
            if state.preserve_inline_selection {
                return self.state.selection();
            }
            let (start, end) = state.painted_selection_points(cx)?;
            custom_block_selection(bounds, start, end)
        });
        self.state.set_selection(selection);
        if let Some(view) = &view {
            // A view that is not selectable records its blocks only for hit
            // testing.
            if view.read(cx).is_selectable() || view.read(cx).selection_adapter.records_hit_test() {
                view.read(cx).selection_adapter.register_copy_projection(
                    super::selection_adapter::CopyProjection::CustomBlock(
                        CustomBlockSelectionProjection {
                            state: self.state.clone(),
                            bounds,
                        },
                    ),
                    cx,
                );
            }
            let visible = bounds.intersect(&window.content_mask().bounds);
            if view.read(cx).is_selectable()
                && visible.size.width > Pixels::ZERO
                && visible.size.height > Pixels::ZERO
            {
                view.read(cx)
                    .selection_adapter
                    .register_inline(vec![visible]);
            }
        }
        self.content.paint(window, cx);
        if selection == Some(BlockSelection::Full) {
            let color = view.as_ref().unwrap().read(cx).text_view_style.selection();
            window.paint_quad(gpui::fill(bounds, color));
        }
    }
}

/// A block is atomic: the selection takes it whole once it crosses the block's
/// edge, and never from a gesture that stays inside it. A press and release
/// within one block is a click on its content — often an interactive card —
/// and the pointer commonly travels a few pixels during a quick click, so
/// counting that travel as a drag would paint the whole block as selected.
fn custom_block_is_selected(
    bounds: Bounds<Pixels>,
    start: Point<Pixels>,
    end: Point<Pixels>,
) -> bool {
    let (start_inside, end_inside) = (bounds.contains(&start), bounds.contains(&end));
    start != end
        && !(start_inside && end_inside)
        && (start_inside
            || end_inside
            || point_in_text_selection(
                bounds.origin,
                bounds.size.width,
                start,
                end,
                bounds.size.height,
            ))
}

/// How many styles a selection takes in, which decides whether
/// [`SelectionFormat::SourceAcrossStyles`] copies the rendered text or the
/// source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelectionStyles {
    None,
    One,
    Mixed,
}

impl SelectionStyles {
    /// Combine two separately selected parts. They are two styles even when
    /// their marks match, because they sit in different blocks or cells.
    fn merge(&mut self, other: Self) {
        *self = match (*self, other) {
            (Self::None, other) | (other, Self::None) => other,
            _ => Self::Mixed,
        };
    }
}

#[derive(Clone, Copy)]
enum BlockTextKind {
    All,
    Selected,
    /// Like `Selected`, but reconstructs Markdown source for the selection
    /// instead of the rendered plain text.
    SelectedSource,
}

struct MeasuredBlock {
    layout_id: LayoutId,
    state: BlockState,
}

/// Records the custom block layouts of one measurement pass; see
/// [`MeasurementSink::update_emptiness`].
#[derive(Default)]
pub(crate) struct MeasurementSink {
    layouts: Mutex<Vec<MeasuredBlock>>,
}

impl MeasurementSink {
    fn record_layout(&self, state: BlockState, layout_id: LayoutId) {
        if let Ok(mut layouts) = self.layouts.lock() {
            layouts.push(MeasuredBlock { layout_id, state });
        }
    }

    /// Records on each laid-out block's state whether it drew nothing, and
    /// answers whether any block's emptiness changed — the next pass lays out
    /// again with the gaps those blocks now choose.
    pub(crate) fn update_emptiness(&self, window: &mut Window) -> bool {
        let Ok(layouts) = self.layouts.lock() else {
            return false;
        };
        let mut changed = false;
        for block in layouts.iter() {
            let is_empty = window.layout_bounds(block.layout_id).size.height <= Pixels::ZERO;
            changed |= block.state.set_empty(is_empty);
        }
        changed
    }
}

impl BlockNode {
    pub(super) fn is_list_item(&self) -> bool {
        matches!(self, Self::ListItem { .. })
    }

    /// Whether this block shows nothing: a link definition, a comment, a `<br>`.
    fn draws_nothing(&self) -> bool {
        match self {
            Self::Definition { .. } | Self::Break { .. } | Self::Unknown => true,
            Self::Root { children, .. } => children.iter().all(Self::draws_nothing),
            Self::Paragraph(paragraph) => paragraph.children().iter().all(|inline| {
                inline.as_image().is_none()
                    && inline.as_custom().is_none()
                    && inline.text().trim().is_empty()
            }),
            _ => false,
        }
    }

    /// Combine all children, omitting the empt parent nodes.
    pub(super) fn compact(self) -> BlockNode {
        match self {
            Self::Root {
                mut children,
                align: None,
                indent: false,
                ..
            } if children.len() == 1 => children.remove(0).compact(),
            _ => self,
        }
    }

    /// Get the span of the node.
    pub fn span(&self) -> Option<Span> {
        match self {
            BlockNode::Root { span, .. } => *span,
            BlockNode::Paragraph(paragraph) => paragraph.span,
            BlockNode::Heading { span, .. } => *span,
            BlockNode::Blockquote { span, .. } => *span,
            BlockNode::Surface { span, .. } => *span,
            BlockNode::List { span, .. } => *span,
            BlockNode::ListItem { span, .. } => *span,
            BlockNode::CodeBlock(code_block) => code_block.span,
            BlockNode::Custom { node, .. } => node.span,
            BlockNode::Table(table) => table.span,
            BlockNode::Break { span, .. } => *span,
            BlockNode::HorizontalRule { span, .. } => *span,
            BlockNode::Definition { span, .. } => *span,
            BlockNode::Unknown { .. } => None,
        }
    }

    pub(super) fn text(&self) -> String {
        self.text_by_kind(BlockTextKind::All)
    }

    /// The selected text within this block, in `format`.
    ///
    /// [`SelectionFormat::Source`] reconstructs the Markdown source of the
    /// selection instead of the rendered text.
    pub(super) fn selected_text(&self, format: SelectionFormat) -> String {
        self.text_by_kind(match format {
            SelectionFormat::Plain => BlockTextKind::Selected,
            SelectionFormat::Source | SelectionFormat::SourceAcrossStyles => {
                BlockTextKind::SelectedSource
            }
        })
    }

    /// How many styles the selection within this block takes in.
    pub(super) fn selection_styles(&self) -> SelectionStyles {
        let mut styles = SelectionStyles::None;
        match self {
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::Surface { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => {
                for child in children {
                    styles.merge(child.selection_styles());
                }
            }
            BlockNode::Paragraph(paragraph) => styles = paragraph.selection_styles(),
            BlockNode::Heading { children, .. } => styles = children.selection_styles(),
            BlockNode::Table(table) => {
                for row in &table.children {
                    for cell in &row.children {
                        styles.merge(cell.children.selection_styles());
                    }
                }
            }
            BlockNode::CodeBlock(code_block) => {
                if code_block.has_selection() {
                    styles = SelectionStyles::One;
                }
            }
            // A plugin's text stands in for content its source spells out.
            BlockNode::Custom { state, .. } => {
                if state.is_selected() {
                    styles = SelectionStyles::Mixed;
                }
            }
            BlockNode::Definition { .. }
            | BlockNode::Break { .. }
            | BlockNode::HorizontalRule { .. }
            | BlockNode::Unknown => {}
        }
        styles
    }

    pub(super) fn selected_source_range(&self) -> SourceRangeSelection {
        let mut selected = SourceRangeSelection::Unselected;
        match self {
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::Surface { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => {
                for child in children {
                    selected.merge(child.selected_source_range());
                }
            }
            BlockNode::Paragraph(paragraph) => selected = paragraph.selected_source_range(),
            BlockNode::Heading { children, .. } => selected = children.selected_source_range(),
            BlockNode::Table(table) => {
                for row in &table.children {
                    for cell in &row.children {
                        selected.merge(cell.children.selected_source_range());
                    }
                }
            }
            BlockNode::CodeBlock(code_block) => selected = code_block.selected_source_range(),
            BlockNode::Custom { node, state } => {
                if state.is_selected() {
                    selected = node
                        .source_range()
                        .map_or(SourceRangeSelection::Unmapped, SourceRangeSelection::Mapped);
                }
            }
            BlockNode::Definition { .. }
            | BlockNode::Break { .. }
            | BlockNode::HorizontalRule { .. }
            | BlockNode::Unknown => {}
        }
        selected
    }

    fn text_by_kind(&self, kind: BlockTextKind) -> String {
        let mut text = String::new();
        match self {
            BlockNode::Root { children, .. } => {
                let block_text = Self::container_text(children, kind);
                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                    // The element is apart from what follows it as well.
                    if matches!(kind, BlockTextKind::SelectedSource) {
                        text.push('\n');
                    }
                }
            }
            BlockNode::Paragraph(paragraph) => {
                let block_text = match kind {
                    BlockTextKind::All => paragraph.text(),
                    BlockTextKind::Selected => paragraph.selected_text(),
                    BlockTextKind::SelectedSource => paragraph.selected_source(),
                };
                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            BlockNode::Heading {
                level, children, ..
            } => {
                let block_text = match kind {
                    BlockTextKind::All => children.text(),
                    BlockTextKind::Selected => children.selected_text(),
                    BlockTextKind::SelectedSource => children.selected_source(),
                };
                if !block_text.is_empty() {
                    // In source mode, prefix the heading marker so a selected
                    // heading round-trips as Markdown (e.g. `## Title`).
                    if matches!(kind, BlockTextKind::SelectedSource) {
                        text.push_str(&"#".repeat(*level as usize));
                        text.push(' ');
                    }
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            BlockNode::List {
                children,
                ordered,
                start,
                ..
            } => {
                if matches!(kind, BlockTextKind::SelectedSource) {
                    // Reconstruct the list source, indenting nested lists and
                    // restoring list markers and task-list checkboxes.
                    text.push_str(&list_selected_source(children, *ordered, *start, ""));
                } else {
                    text.push_str(&Self::children_text(children, kind));
                }
            }
            BlockNode::ListItem { children, .. } => {
                text.push_str(&Self::children_text(children, kind));
            }
            BlockNode::Blockquote { children, .. } => {
                let block_text = Self::container_text(children, kind);

                if !block_text.is_empty() {
                    if matches!(kind, BlockTextKind::SelectedSource) {
                        text.push_str(&quoted_source(None, &block_text));
                    } else {
                        text.push_str(&block_text);
                    }
                    text.push('\n');
                }
            }
            BlockNode::Surface { name, children, .. } => {
                let block_text = Self::container_text(children, kind);
                if matches!(kind, BlockTextKind::SelectedSource) {
                    // Quoted under its marker, as a blockquote's selection is
                    // quoted, so that it round-trips as the same surface.
                    if !block_text.is_empty() {
                        text.push_str(&quoted_source(Some(name), &block_text));
                        text.push('\n');
                    }
                } else {
                    text.push_str(&block_text);
                }
            }
            BlockNode::Table(table) => {
                if matches!(kind, BlockTextKind::SelectedSource) {
                    let block_text = table_selected_source(table);
                    if !block_text.is_empty() {
                        text.push_str(&block_text);
                        text.push('\n');
                    }
                } else {
                    let mut block_text = String::new();
                    for row in table.children.iter() {
                        let mut row_texts = vec![];
                        for cell in row.children.iter() {
                            match kind {
                                BlockTextKind::All => row_texts.push(cell.children.text()),
                                // Source is handled above; only Selected reaches
                                // here. A cell with nothing selected adds nothing,
                                // so a selection in one cell copies only its text.
                                _ => {
                                    let selected = cell.children.selected_text();
                                    if !selected.is_empty() {
                                        row_texts.push(selected);
                                    }
                                }
                            }
                        }
                        if !row_texts.is_empty() {
                            block_text.push_str(&row_texts.join(" "));
                            block_text.push('\n');
                        }
                    }

                    if !block_text.is_empty() {
                        text.push_str(&block_text);
                        text.push('\n');
                    }
                }
            }
            BlockNode::CodeBlock(code_block) => {
                let block_text = match kind {
                    BlockTextKind::All => code_block.text(),
                    BlockTextKind::Selected => code_block.selected_text(),
                    BlockTextKind::SelectedSource => code_block.selected_source(),
                };
                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            BlockNode::Custom { node, state } => {
                if matches!(kind, BlockTextKind::All) || state.is_selected() {
                    let content = match kind {
                        BlockTextKind::SelectedSource => Cow::Owned(node.to_markdown()),
                        _ => Cow::Borrowed(node.as_text()),
                    };
                    if !content.is_empty() {
                        text.push_str(&content);
                        text.push('\n');
                    }
                }
            }
            BlockNode::Definition { .. }
            | BlockNode::Break { .. }
            | BlockNode::HorizontalRule { .. }
            | BlockNode::Unknown { .. } => {}
        }

        text
    }

    fn children_text(children: &[BlockNode], kind: BlockTextKind) -> String {
        let mut text = String::new();
        for child in children.iter() {
            text.push_str(&child.text_by_kind(kind));
        }

        text
    }

    /// The text of the blocks inside a quote or an HTML element. Selected source
    /// keeps the blank line between blocks, without which Markdown joins two
    /// paragraphs.
    fn container_text(children: &[BlockNode], kind: BlockTextKind) -> String {
        if !matches!(kind, BlockTextKind::SelectedSource) {
            return Self::children_text(children, kind);
        }
        children
            .iter()
            .map(|child| child.text_by_kind(kind))
            .map(|text| text.trim_end_matches('\n').to_string())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Synchronously clear the selection stored in every inline state.
    ///
    /// Mirrors the [`selected_text`](Self::selected_text) traversal so the
    /// selection can be cleared without relying on a repaint.
    /// Whether this block carries a selection, even an empty one.
    ///
    /// A block only learns its selection when it is painted, so this doubles as
    /// "this block was on screen while the selection was made". An empty
    /// selection is the caret left by the press that started the drag, which is
    /// why it counts (see [`ParsedDocument::selected_text`]).
    pub(super) fn has_selection(&self) -> bool {
        match self {
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::Surface { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => {
                children.iter().any(|child| child.has_selection())
            }
            BlockNode::Paragraph(paragraph) => paragraph.has_selection(),
            BlockNode::Heading { children, .. } => children.has_selection(),
            BlockNode::Table(table) => table.children.iter().any(|row| {
                row.children
                    .iter()
                    .any(|cell| cell.children.has_selection())
            }),
            BlockNode::CodeBlock(code_block) => code_block.has_selection(),
            BlockNode::Custom { state, .. } => {
                // An observed empty endpoint must suppress virtualized copy fallback.
                state.has_selection_observation()
            }
            BlockNode::Definition { .. }
            | BlockNode::Break { .. }
            | BlockNode::HorizontalRule { .. }
            | BlockNode::Unknown { .. } => false,
        }
    }

    /// Whether this block holds the selection at address `key`, which a
    /// [`CopyProjection`](super::selection_adapter::CopyProjection) projects to.
    pub(super) fn has_state(&self, key: usize) -> bool {
        let mut found = false;
        self.for_each_state(&mut |state| found |= state == key);
        found
    }

    /// The addresses of all the selections this block holds.
    pub(super) fn states(&self) -> HashSet<usize> {
        let mut states = HashSet::new();
        self.for_each_state(&mut |state| {
            states.insert(state);
        });
        states
    }

    fn for_each_state(&self, visit: &mut impl FnMut(usize)) {
        match self {
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::Surface { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => {
                for child in children.iter() {
                    child.for_each_state(visit);
                }
            }
            BlockNode::Paragraph(paragraph) => paragraph.for_each_state(visit),
            BlockNode::Heading { children, .. } => children.for_each_state(visit),
            BlockNode::Table(table) => {
                for row in table.children.iter() {
                    for cell in row.children.iter() {
                        cell.children.for_each_state(visit);
                    }
                }
            }
            BlockNode::CodeBlock(code_block) => visit(code_block.state_key()),
            BlockNode::Custom { state, .. } => visit(state.key()),
            BlockNode::Definition { .. }
            | BlockNode::Break { .. }
            | BlockNode::HorizontalRule { .. }
            | BlockNode::Unknown => {}
        }
    }

    pub(super) fn clear_selection(&self) {
        match self {
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::Surface { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => {
                for child in children.iter() {
                    child.clear_selection();
                }
            }
            BlockNode::Paragraph(paragraph) => paragraph.clear_selection(),
            BlockNode::Heading { children, .. } => children.clear_selection(),
            BlockNode::Table(table) => {
                for row in table.children.iter() {
                    for cell in row.children.iter() {
                        cell.children.clear_selection();
                    }
                }
            }
            BlockNode::CodeBlock(code_block) => code_block.clear_selection(),
            BlockNode::Custom { state, .. } => {
                state.clear_selection();
            }
            BlockNode::Definition { .. }
            | BlockNode::Break { .. }
            | BlockNode::HorizontalRule { .. }
            | BlockNode::Unknown { .. } => {}
        }
    }

    /// Takes the address and title of each reference link from `other`, the
    /// same block parsed again. A reference link is drawn with those of its
    /// definition, never its own, so what was laid out for the block holds.
    ///
    /// Returns whether a link changed.
    pub(super) fn take_reference_links(&mut self, other: &Self) -> bool {
        match (self, other) {
            (
                BlockNode::Root { children, .. },
                BlockNode::Root {
                    children: others, ..
                },
            )
            | (
                BlockNode::Blockquote { children, .. },
                BlockNode::Blockquote {
                    children: others, ..
                },
            )
            | (
                BlockNode::Surface { children, .. },
                BlockNode::Surface {
                    children: others, ..
                },
            )
            | (
                BlockNode::List { children, .. },
                BlockNode::List {
                    children: others, ..
                },
            )
            | (
                BlockNode::ListItem { children, .. },
                BlockNode::ListItem {
                    children: others, ..
                },
            ) => children
                .iter_mut()
                .zip(others)
                .fold(false, |changed, (child, other)| {
                    child.take_reference_links(other) | changed
                }),
            (BlockNode::Paragraph(paragraph), BlockNode::Paragraph(other))
            | (
                BlockNode::Heading {
                    children: paragraph,
                    ..
                },
                BlockNode::Heading {
                    children: other, ..
                },
            ) => paragraph.take_reference_links(other),
            (BlockNode::Table(table), BlockNode::Table(other)) => {
                let cells = table.children.iter_mut().flat_map(|row| &mut row.children);
                let others = other.children.iter().flat_map(|row| &row.children);
                let changed = cells.zip(others).fold(false, |changed, (cell, other)| {
                    cell.children.take_reference_links(&other.children) | changed
                });
                if changed {
                    // Its Markdown has the addresses.
                    table.table_data_cache = TableDataCache::default();
                }
                changed
            }
            _ => false,
        }
    }
}

#[allow(unused)]
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LinkMark {
    pub url: SharedString,
    /// Optional identifier for footnotes.
    pub identifier: Option<SharedString>,
    pub title: Option<SharedString>,
}

/// Baseline adjustment for spans marked `<sup>` or `<sub>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextScript {
    Super,
    Sub,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct TextMark {
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub underline: bool,
    pub code: bool,
    /// Highlight (`<mark>`) the text with this background color.
    ///
    /// `None` means the text is not highlighted.
    pub highlight: Option<Hsla>,
    pub link: Option<LinkMark>,
    pub script: Option<TextScript>,
}

impl TextMark {
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn strikethrough(mut self) -> Self {
        self.strikethrough = true;
        self
    }

    pub fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    pub fn code(mut self) -> Self {
        self.code = true;
        self
    }

    /// Mark the text as highlighted (`<mark>`) with the given background color.
    pub fn highlight(mut self, color: Hsla) -> Self {
        self.highlight = Some(color);
        self
    }

    pub fn link(mut self, link: impl Into<LinkMark>) -> Self {
        self.link = Some(link.into());
        self
    }

    pub fn superscript(mut self) -> Self {
        self.script = Some(TextScript::Super);
        self
    }

    pub fn subscript(mut self) -> Self {
        self.script = Some(TextScript::Sub);
        self
    }

    pub fn merge(&mut self, other: TextMark) {
        self.bold |= other.bold;
        self.italic |= other.italic;
        self.strikethrough |= other.strikethrough;
        self.underline |= other.underline;
        self.code |= other.code;
        if other.highlight.is_some() {
            self.highlight = other.highlight;
        }
        if let Some(link) = other.link {
            self.link = Some(link);
        }
        if self.script.is_none() {
            self.script = other.script;
        }
    }
}

/// The bytes
#[derive(Debug, Default, Copy, Clone, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// The vertical position of an inline image in its line, named after the CSS
/// `vertical-align` keywords.
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub enum VerticalAlign {
    /// The image bottom sits on the text baseline, as in browsers.
    #[default]
    Baseline,
    /// The image is centered on the text line.
    Middle,
    /// The image top lines up with the top of the text.
    TextTop,
    /// The image top lines up with the top of the line.
    Top,
    /// The image bottom lines up with the bottom of the line.
    Bottom,
}

impl VerticalAlign {
    /// Parses the legacy HTML `<img align>` attribute, mapped as the HTML
    /// standard's rendering section does. Horizontal values return `None`.
    pub fn from_html_align(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "baseline" | "bottom" => Some(Self::Baseline),
            "middle" | "absmiddle" | "center" | "abscenter" => Some(Self::Middle),
            "texttop" => Some(Self::TextTop),
            "top" => Some(Self::Top),
            "absbottom" => Some(Self::Bottom),
            _ => None,
        }
    }
}

#[allow(unused)]
#[derive(Default, Clone)]
pub struct ImageNode {
    pub url: SharedUri,
    pub link: Option<LinkMark>,
    pub title: Option<SharedString>,
    pub alt: Option<SharedString>,
    pub width: Option<DefiniteLength>,
    pub height: Option<DefiniteLength>,
    /// How the image sits against the text line, like CSS `vertical-align`.
    pub vertical_align: VerticalAlign,
    pub(crate) span: Option<Span>,
    /// The image a `data:` URL carries, decoded on first render and kept for
    /// the node's lifetime so it is not decoded again every frame.
    pub(super) embedded: OnceLock<Option<Arc<Image>>>,
}

impl ImageNode {
    pub fn title(&self) -> String {
        self.title
            .clone()
            .unwrap_or_else(|| self.alt.clone().unwrap_or_default())
            .to_string()
    }

    /// The [`ImageSource`] to render, without granting implicit filesystem
    /// access.
    ///
    /// A `data:` URL carries its image inline, so it is decoded here rather
    /// than handed to GPUI's resource loader, which only fetches over HTTP.
    /// Every other document-provided value remains URI-backed, including
    /// `file://` and scheme-less strings.
    pub(super) fn source(&self) -> ImageSource {
        match self.embedded.get_or_init(|| data_url_image(&self.url)) {
            Some(image) => ImageSource::Image(image.clone()),
            None => self.url.clone().into(),
        }
    }
}

impl std::fmt::Debug for ImageNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageNode")
            .field("url", &self.url)
            .field("link", &self.link)
            .field("title", &self.title)
            .field("alt", &self.alt)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("vertical_align", &self.vertical_align)
            .field("span", &self.span)
            .finish()
    }
}

impl PartialEq for ImageNode {
    fn eq(&self, other: &Self) -> bool {
        self.url == other.url
            && self.link == other.link
            && self.title == other.title
            && self.alt == other.alt
            && self.width == other.width
            && self.height == other.height
            && self.vertical_align == other.vertical_align
            && self.span == other.span
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SourceSegment {
    pub(crate) rendered: Range<usize>,
    pub(crate) source: Range<usize>,
    /// Whether each rendered character came from a source character of the
    /// same length, so that part of the segment maps to part of its source.
    /// A decoded entity or an escape maps only as a whole, even an entity
    /// whose characters take as many bytes as its source, like `&acE;`.
    pub(crate) linear: bool,
}

pub(crate) enum SourceRangeSelection {
    Unselected,
    Mapped(Range<usize>),
    Unmapped,
}

impl SourceRangeSelection {
    pub(crate) fn merge(&mut self, other: Self) {
        match (&mut *self, other) {
            (_, Self::Unselected) => {}
            (_, Self::Unmapped) => *self = Self::Unmapped,
            (Self::Unselected, mapped @ Self::Mapped(_)) => *self = mapped,
            (Self::Mapped(selected), Self::Mapped(range)) => {
                selected.start = selected.start.min(range.start);
                selected.end = selected.end.max(range.end);
            }
            (Self::Unmapped, Self::Mapped(_)) => {}
        }
    }

    pub(crate) fn into_range(self) -> Option<Range<usize>> {
        match self {
            Self::Mapped(range) => Some(range),
            Self::Unselected | Self::Unmapped => None,
        }
    }
}

fn source_range_for_segments(
    segments: &[SourceSegment],
    selection: Range<usize>,
) -> Option<Range<usize>> {
    fn mapped_source_start(segment: &SourceSegment, rendered_start: usize) -> usize {
        if segment.linear {
            segment.source.start + rendered_start.saturating_sub(segment.rendered.start)
        } else {
            segment.source.start
        }
    }

    fn mapped_source_end(segment: &SourceSegment, rendered_end: usize) -> usize {
        if segment.linear {
            segment.source.start
                + rendered_end
                    .min(segment.rendered.end)
                    .saturating_sub(segment.rendered.start)
        } else {
            segment.source.end
        }
    }

    if selection.start >= selection.end {
        return None;
    }

    let mut overlapping = segments.iter().filter(|segment| {
        segment.rendered.start < selection.end && segment.rendered.end > selection.start
    });
    let first = overlapping.next()?;
    if first.rendered.start > selection.start {
        return None;
    }
    let mut rendered_end = first.rendered.end;
    let source_start = mapped_source_start(first, selection.start);
    let mut source_end = mapped_source_end(first, selection.end);
    for segment in overlapping {
        if segment.rendered.start > rendered_end {
            return None;
        }
        rendered_end = rendered_end.max(segment.rendered.end);
        source_end = mapped_source_end(segment, selection.end);
    }
    (rendered_end >= selection.end).then_some(source_start..source_end)
}

/// One run of inline content in a [`Paragraph`]: marked text, an image or a
/// custom inline node.
#[derive(Default, Clone, Debug)]
pub struct InlineNode {
    /// The text content.
    pub(crate) text: SharedString,
    pub(crate) image: Option<ImageNode>,
    pub(crate) custom: Option<MarkdownNode>,
    custom_selection: Arc<Mutex<bool>>,
    /// The text styles, each tuple contains the range of the text and the style.
    pub(crate) marks: Vec<(Range<usize>, TextMark)>,
    /// Rendered UTF-8 byte spans paired with their exact Markdown source spans.
    pub(crate) source_segments: Vec<SourceSegment>,
    pub(crate) soft_break_ranges: Vec<Range<usize>>,

    pub(super) state: Arc<Mutex<InlineState>>,
}

impl PartialEq for InlineNode {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && self.image == other.image
            && self.custom == other.custom
            && self.marks == other.marks
            && self.source_segments == other.source_segments
            && self.soft_break_ranges == other.soft_break_ranges
    }
}

fn set_leaf_key(state: &mut Arc<Mutex<InlineState>>, key: u64) {
    let text = state
        .lock()
        .map(|state| state.text.clone())
        .unwrap_or_default();
    // Rekeying gives this clone a fresh identity without mutating other clones.
    let mut fresh = InlineState::default();
    fresh.text = text;
    fresh.editor_key = Some(key);
    *state = Arc::new(Mutex::new(fresh));
}

/// The length of the longest run of backticks in `code`.
fn longest_backtick_run(code: &str) -> usize {
    code.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// `code` between backticks: more of them than any run inside it, which would
/// end the span early, and padded when it starts or ends with one.
fn code_span(code: &str) -> String {
    let delimiter = "`".repeat(longest_backtick_run(code) + 1);
    let padding = if code.starts_with('`') || code.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{delimiter}{padding}{code}{padding}{delimiter}")
}

/// `code` in a fenced block, with a fence longer than any run of backticks
/// inside it.
fn fenced_code(lang: &str, code: &str) -> String {
    let fence = "`".repeat((longest_backtick_run(code) + 1).max(3));
    format!("{fence}{lang}\n{code}\n{fence}")
}

/// What a link or an image has between its parentheses. A space or an unpaired
/// parenthesis would end the address early, and a backslash can escape what
/// follows it, so such a `url` goes in angle brackets.
fn link_target(url: &str, title: Option<&SharedString>) -> String {
    let mut open = 0usize;
    let ends_early = url.chars().any(|c| match c {
        '(' => {
            open += 1;
            false
        }
        ')' if open > 0 => {
            open -= 1;
            false
        }
        _ => matches!(c, ')' | ' ' | '\\') || c.is_ascii_control(),
    }) || open > 0
        || url.starts_with('<')
        // Without an address the title would be read as one.
        || (url.is_empty() && title.is_some());
    let mut target = String::new();
    if ends_early {
        target.push('<');
        for c in url.chars() {
            match c {
                // Not even angle brackets can hold a line break.
                '\n' => target.push_str("%0A"),
                '\r' => target.push_str("%0D"),
                '\\' | '<' | '>' => target.extend(['\\', c]),
                _ => target.push(c),
            }
        }
        target.push('>');
    } else {
        target.push_str(url);
    }
    if let Some(title) = title {
        let title = title.replace('\\', "\\\\").replace('"', "\\\"");
        target.push_str(&format!(" \"{title}\""));
    }
    target
}

/// Wrap `text` with the Markdown syntax implied by `mark`.
///
/// This mirrors the per-mark formatting in [`Paragraph::to_markdown`] but
/// operates on an already-sliced run, so it can reconstruct the Markdown
/// source for a *partial* text selection. Applied inside-out (innermost markup
/// first) so nested emphasis like `**_x_**` round-trips.
pub(crate) fn wrap_with_mark(text: &str, mark: &TextMark) -> String {
    if text.is_empty() {
        return String::new();
    }

    // `**` and its like neither open before white space nor close after it, so
    // white space at the edges, as in half a bold phrase, stays outside.
    let content = text.trim();
    if content.len() < text.len() && (mark.bold || mark.italic || mark.strikethrough) && !mark.code
    {
        let start = text.len() - text.trim_start().len();
        return format!(
            "{}{}{}",
            &text[..start],
            wrap_with_mark(content, mark),
            &text[start + content.len()..]
        );
    }

    let mut out = text.to_string();
    if mark.code {
        out = code_span(&out);
    }
    if mark.italic {
        out = format!("*{}*", out);
    }
    if mark.bold {
        out = format!("**{}**", out);
    }
    if mark.strikethrough {
        out = format!("~~{}~~", out);
    }
    if mark.underline {
        // Markdown has no underline syntax, and `__` reads as bold to most
        // parsers, so fall back to the inline HTML `<u>` parses from.
        out = format!("<u>{}</u>", out);
    }
    if let Some(script) = mark.script {
        out = match script {
            TextScript::Super => format!("<sup>{}</sup>", out),
            TextScript::Sub => format!("<sub>{}</sub>", out),
        };
    }
    if mark.highlight.is_some() {
        out = format!("=={}==", out);
    }
    if let Some(link) = &mark.link {
        out = format!("[{}]({})", out, link_target(&link.url, link.title.as_ref()));
    }
    out
}

/// Keep syntax and marks separate until all selected runs and atomic objects
/// have been collected. Wrapping every run independently creates adjacent `*`
/// delimiters that can turn italic formulas into bold ones when pasted.
#[derive(Default)]
struct MarkdownSource {
    pieces: Vec<(String, Vec<TextMark>)>,
    /// Whether an inline object or image was emitted, whose rendered text
    /// stands in for source that spells out more.
    has_objects: bool,
}

impl MarkdownSource {
    fn push_str(&mut self, source: &str) {
        self.push_marked(source, &TextMark::default());
    }

    fn push_marked(&mut self, source: &str, mark: &TextMark) {
        if source.is_empty() {
            return;
        }
        // Outer-to-inner order for equally extensive marks. When a mark spans
        // more neighboring pieces, serialize it outside the shorter marks.
        let mut layers = Vec::new();
        if let Some(link) = &mark.link {
            layers.push(TextMark {
                link: Some(link.clone()),
                ..Default::default()
            });
        }
        if let Some(highlight) = mark.highlight {
            layers.push(TextMark {
                highlight: Some(highlight),
                ..Default::default()
            });
        }
        if mark.underline {
            layers.push(TextMark::default().underline());
        }
        if let Some(script) = mark.script {
            layers.push(TextMark {
                script: Some(script),
                ..Default::default()
            });
        }
        if mark.strikethrough {
            layers.push(TextMark::default().strikethrough());
        }
        if mark.bold {
            layers.push(TextMark::default().bold());
        }
        if mark.italic {
            layers.push(TextMark::default().italic());
        }
        if mark.code {
            layers.push(TextMark::default().code());
        }
        self.pieces.push((source.to_string(), layers));
    }

    fn push_text(
        &mut self,
        text: &str,
        marks: &[(Range<usize>, TextMark)],
        selection: Range<usize>,
    ) {
        let start = selection.start.min(text.len());
        let end = selection.end.min(text.len());
        if start >= end {
            return;
        }
        // Marks overlap (a parent mark covers its children's) and need not be
        // sorted, but one piece carries one mark: cut the selection at every
        // mark edge and merge the marks active on each part. Emitting each
        // mark's range over the text would write the overlap twice.
        let mut boundaries = vec![start, end];
        for (range, _) in marks {
            let lo = range.start.max(start);
            let hi = range.end.min(end);
            if lo < hi {
                boundaries.push(lo);
                boundaries.push(hi);
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();

        let mut cursor = start;
        for part in boundaries.windows(2) {
            let (lo, hi) = (part[0], part[1]);
            if cursor < lo {
                self.push_str(&text[cursor..lo]);
            }
            let mut mark = TextMark::default();
            let mut marked = false;
            for (range, candidate) in marks {
                if range.start <= lo && hi <= range.end {
                    mark.merge(candidate.clone());
                    marked = true;
                }
            }
            if marked {
                self.push_marked(&text[lo..hi], &mark);
            } else {
                self.push_str(&text[lo..hi]);
            }
            cursor = hi;
        }
        debug_assert_eq!(cursor, end);
    }

    fn push_images(&mut self, images: &[String]) {
        if images.is_empty() {
            return;
        }
        self.has_objects = true;
        self.push_str(&images.join(""));
    }

    fn push_object(&mut self, node: &InlineNode) {
        self.has_objects = true;
        let mut mark = TextMark::default();
        for (_, layer) in &node.marks {
            mark.merge(layer.clone());
        }
        self.push_marked(&node.custom.as_ref().unwrap().to_markdown(), &mark);
    }

    fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    fn styles(&self) -> SelectionStyles {
        if self.is_empty() {
            SelectionStyles::None
        } else if !self.has_objects && self.pieces.windows(2).all(|pair| pair[0].1 == pair[1].1) {
            SelectionStyles::One
        } else {
            SelectionStyles::Mixed
        }
    }

    fn finish(mut self) -> String {
        fn write(pieces: &mut [(String, Vec<TextMark>)]) -> String {
            let mut out = String::new();
            let mut offset = 0;
            while offset < pieces.len() {
                let Some((mark, count)) = pieces[offset]
                    .1
                    .iter()
                    .map(|mark| {
                        let count = pieces[offset..]
                            .iter()
                            .take_while(|(_, layers)| layers.contains(mark))
                            .count();
                        (mark.clone(), count)
                    })
                    .reduce(|best, candidate| {
                        if candidate.1 > best.1 {
                            candidate
                        } else {
                            best
                        }
                    })
                else {
                    out.push_str(&pieces[offset].0);
                    offset += 1;
                    continue;
                };
                let group = &mut pieces[offset..offset + count];
                for (_, layers) in group.iter_mut() {
                    layers.retain(|layer| layer != &mark);
                }
                let content = write(group);
                out.push_str(&wrap_with_mark(&content, &mark));
                offset += count;
            }
            out
        }
        write(&mut self.pieces)
    }
}

/// How a selection covers one rendered run, so the caller can tell whether it
/// continues into an adjacent inline image.
#[derive(Default)]
struct RunSelection {
    emitted: bool,
    at_start: bool,
    at_end: bool,
}

/// Emit the selected part of one rendered run, preceded by the images the
/// selection has run into. `run` holds the run's children with their offset
/// into the run's concatenated text.
fn emit_run(
    state: &Arc<Mutex<InlineState>>,
    run: &[(usize, &InlineNode)],
    pending_images: &mut Vec<String>,
    out: &mut MarkdownSource,
) -> RunSelection {
    let mut selected = RunSelection::default();
    let Ok(state) = state.lock() else {
        return selected;
    };
    let Some(selection) = &state.selection else {
        return selected;
    };
    if selection.start >= selection.end {
        return selected;
    }

    selected.at_start = selection.start == 0;
    selected.at_end = selection.end >= state.text.len();

    for (start, child) in run {
        let end = start + child.text.len();
        let lo = selection.start.max(*start);
        let hi = selection.end.min(end);
        if lo >= hi {
            continue;
        }

        if !selected.emitted {
            if selected.at_start {
                out.push_images(pending_images);
            }
            pending_images.clear();
        }
        selected.emitted = true;

        out.push_text(&child.text, &child.marks, (lo - start)..(hi - start));
    }

    selected
}

/// The Markdown source for an inline image, e.g. `![alt](url "title")`, inside
/// its link when it has one.
fn image_markdown(image: &ImageNode) -> String {
    let alt = image.alt.clone().unwrap_or_default();
    let markdown = format!(
        "![{}]({})",
        alt,
        link_target(&image.url, image.title.as_ref())
    );
    match &image.link {
        Some(link) if !link.url.is_empty() => {
            wrap_with_mark(&markdown, &TextMark::default().link(link.clone()))
        }
        _ => markdown,
    }
}

/// Reconstruct the Markdown source for the `selection` sub-range of a text run
/// carrying `marks`.
///
/// `selection` is a byte range into `text`. For each mark that overlaps the
/// selection, the overlapping slice is wrapped in the mark's Markdown syntax
/// (see [`wrap_with_mark`]); slices not covered by any mark are emitted
/// verbatim. This lets a rendered-offset selection be copied back as Markdown
/// source (e.g. selecting inside a `**bold**` run yields `**bold**`).
#[cfg(test)]
pub(crate) fn reconstruct_markdown(
    text: &str,
    marks: &[(Range<usize>, TextMark)],
    selection: Range<usize>,
) -> String {
    let mut source = MarkdownSource::default();
    source.push_text(text, marks, selection);
    source.finish()
}

/// Reconstruct the Markdown source of the selected cells of `table`.
///
/// Cells emit their own selected source; rows are piped (`| a | b |`) and the
/// delimiter/alignment row is inserted after the first row, so a selected
/// table round-trips as a Markdown table. A selection in one cell (a drag that
/// started in a cell stays in it) is that cell's source alone. Returns an empty
/// string when no cell is selected.
fn table_selected_source(table: &Table) -> String {
    let cell_source = |cell: &TableCell| cell.children.selected_source().replace('\n', " ");

    let mut selected = table
        .children
        .iter()
        .flat_map(|row| row.children.iter())
        .map(cell_source)
        .filter(|source| !source.trim().is_empty());
    match (selected.next(), selected.next()) {
        (None, _) => return String::new(),
        (Some(only), None) => return only.trim().to_string(),
        _ => {}
    }

    let mut lines: Vec<String> = Vec::new();
    for (row_ix, row) in table.children.iter().enumerate() {
        let cells: Vec<String> = row
            .children
            .iter()
            .map(|cell| cell_source(cell).trim().replace('|', "\\|"))
            .collect();
        lines.push(format!("| {} |", cells.join(" | ")));

        // The Markdown delimiter row carries the column alignments and must
        // follow the header row.
        if row_ix == 0 {
            let aligns: Vec<String> = (0..row.children.len())
                .map(|ix| {
                    match table.column_align(ix) {
                        ColumnumnAlign::None | ColumnumnAlign::Left => ":--",
                        ColumnumnAlign::Center => ":-:",
                        ColumnumnAlign::Right => "--:",
                    }
                    .to_string()
                })
                .collect();
            lines.push(format!("| {} |", aligns.join(" | ")));
        }
    }

    lines.join("\n")
}

/// `text` as the source of a blockquote, each line prefixed with `> ` so it
/// round-trips as Markdown, under a block surface's `[!marker]` line when it has
/// one.
fn quoted_source(marker: Option<&SharedString>, text: &str) -> String {
    marker
        .map(|name| format!("[!{name}]"))
        .into_iter()
        .chain(text.trim_end_matches('\n').lines().map(str::to_string))
        .map(|line| {
            if line.is_empty() {
                ">".to_string()
            } else {
                format!("> {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Reconstruct the Markdown source of the selected items of a list.
///
/// Restores the list marker (`- ` / `N. `) and task-list checkbox (`[x] ` /
/// `[ ] `) of each item, and recurses into nested lists with a deeper `indent`
/// so nesting is preserved. `indent` is the leading whitespace for this level;
/// nested levels are indented by the width of the parent marker so continuation
/// and sub-list lines align under the item text. Items with no selected content
/// are skipped but still consume an ordered number, so the remaining items keep
/// their original numbering.
fn list_selected_source(
    children: &[BlockNode],
    ordered: bool,
    start: Option<u32>,
    indent: &str,
) -> String {
    let mut out = String::new();
    let mut item_ix = 0usize;

    for child in children {
        let BlockNode::ListItem {
            children: item_children,
            checked,
            spread,
            ..
        } = child
        else {
            continue;
        };

        let marker = if ordered {
            format!("{}. ", ordered_list_ordinal(start, item_ix))
        } else {
            "- ".to_string()
        };
        let checkbox = match checked {
            Some(true) => "[x] ",
            Some(false) => "[ ] ",
            None => "",
        };
        let child_indent = format!("{}{}", indent, " ".repeat(marker.len()));

        // Split the item into its own content and what starts with its first
        // nested list, so the nested lists can be indented under the content.
        let mut content = String::new();
        let mut joins_text = false;
        let mut nested = String::new();
        let mut below_text = false;
        for sub in item_children {
            if let BlockNode::List {
                children: sub_children,
                ordered: sub_ordered,
                start: sub_start,
                ..
            } = sub
            {
                let list =
                    list_selected_source(sub_children, *sub_ordered, *sub_start, &child_indent);
                // `3.` right below a line of text would continue that line.
                if below_text && !list.is_empty() {
                    nested.push('\n');
                }
                below_text = false;
                nested.push_str(&list);
            } else if nested.is_empty() {
                let source = sub.text_by_kind(BlockTextKind::SelectedSource);
                if source.is_empty() {
                    continue;
                }
                // Without the blank line Markdown joins text to a paragraph, a
                // quote or a table above it. HTML items are never `spread`,
                // whatever they hold.
                let is_text = matches!(sub, BlockNode::Paragraph(_) | BlockNode::Root { .. });
                if !content.is_empty() && (*spread || (joins_text && is_text)) {
                    content.truncate(content.trim_end_matches('\n').len());
                    content.push_str("\n\n");
                }
                joins_text = is_text
                    || matches!(
                        sub,
                        BlockNode::Blockquote { .. }
                            | BlockNode::Surface { .. }
                            | BlockNode::Table(_)
                    );
                content.push_str(&source);
            } else {
                // Text below a nested list stays below it, after a blank line:
                // without one it would continue the last nested item.
                let below = sub.text_by_kind(BlockTextKind::SelectedSource);
                for (ix, line) in below.trim_end_matches('\n').lines().enumerate() {
                    if ix == 0 {
                        nested.push('\n');
                    }
                    if !line.is_empty() {
                        nested.push_str(&child_indent);
                        nested.push_str(line);
                    }
                    nested.push('\n');
                    below_text = true;
                }
            }
        }
        let content = content.trim_end_matches('\n');

        if content.is_empty() && nested.is_empty() {
            item_ix += 1;
            continue;
        }

        if content.is_empty() {
            // An item whose only selected content is a nested list.
            out.push_str(indent);
            out.push_str(&marker);
            out.push_str(checkbox.trim_end());
            out.push('\n');
        } else {
            // The first line carries the marker and checkbox; continuation
            // lines are indented to align under the item text.
            let mut lines = content.lines();
            if let Some(first) = lines.next() {
                out.push_str(indent);
                out.push_str(&marker);
                out.push_str(checkbox);
                out.push_str(first);
                out.push('\n');
            }
            for line in lines {
                if !line.is_empty() {
                    out.push_str(&child_indent);
                    out.push_str(line);
                }
                out.push('\n');
            }
        }
        out.push_str(&nested);
        item_ix += 1;
    }

    out
}

impl InlineNode {
    /// A run of text with no marks.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            image: None,
            custom: None,
            custom_selection: Arc::default(),
            marks: vec![],
            source_segments: vec![],
            soft_break_ranges: vec![],
            state: Arc::new(Mutex::new(InlineState::default())),
        }
    }

    /// A custom inline node, an atomic object in the flow.
    pub fn custom(node: MarkdownNode) -> Self {
        let mut this = Self::new(node.as_text().to_string());
        this.custom = Some(node);
        this
    }

    /// An inline image, an atomic object in the flow.
    pub fn image(image: ImageNode) -> Self {
        let mut this = Self::new("");
        this.image = Some(image);
        this
    }

    /// Sets the marks, each a byte range of the text and its style.
    pub fn marks(mut self, marks: Vec<(Range<usize>, TextMark)>) -> Self {
        self.marks = marks;
        self
    }

    /// The text of the run (the fallback text of a custom node, empty for an image).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The Markdown soft breaks as UTF-8 byte ranges in [Self::text].
    ///
    /// Each range covers the space displayed for the break, or is empty at
    /// the join when the break displays no space. Hard breaks are excluded.
    pub fn soft_break_ranges(&self) -> &[Range<usize>] {
        &self.soft_break_ranges
    }

    /// The image, when this run is an image.
    pub fn as_image(&self) -> Option<&ImageNode> {
        self.image.as_ref()
    }

    /// The custom node, when this run is one.
    pub fn as_custom(&self) -> Option<&MarkdownNode> {
        self.custom.as_ref()
    }

    /// The marks, each a byte range of the text and its style.
    pub fn mark_runs(&self) -> &[(Range<usize>, TextMark)] {
        &self.marks
    }

    pub(crate) fn source_segments(mut self, source_segments: Vec<SourceSegment>) -> Self {
        self.source_segments = source_segments;
        self
    }

    fn selected_source_range(&self, selection: Range<usize>) -> Option<Range<usize>> {
        source_range_for_segments(&self.source_segments, selection)
    }

    /// The address of the selection a custom inline node's object shares
    /// with this node, which tells the node that painted a projection.
    pub(super) fn custom_selection_key(&self) -> usize {
        Arc::as_ptr(&self.custom_selection) as *const () as usize
    }
}

/// The paragraph element, contains multiple text nodes.
///
/// Unlike other Element, this is cloneable, because it is used in the Node AST.
/// We are keep the selection state inside this AST Nodes.
#[derive(Debug, Clone, Default)]
pub struct Paragraph {
    pub(super) span: Option<Span>,
    pub(super) children: Vec<InlineNode>,
    pub(crate) state: Arc<Mutex<InlineState>>,
    /// What the render paths derive from `children`, kept between frames;
    /// see [`ParagraphRender`] and [`FlowRender`].
    pub(super) render_cache: ParagraphRenderCache,
}

/// Derived state, invisible to `Debug` and equality.
///
/// A clone carries what was cached so far: the cached value is a pure
/// function of the children and the style it is keyed on, a clone has the
/// same children, and every mutation of the children replaces the cache
/// (`invalidate_render_cache`), but for the address of a reference link
/// ([`BlockNode::take_reference_links`]), which each render resolves again.
/// Streaming reparses deep-clone the document on every append, and an empty
/// clone made every paragraph rebuild.
#[derive(Default)]
pub(super) struct ParagraphRenderCache {
    /// The plain (text-only) path's render.
    plain: Mutex<Option<Arc<ParagraphRender>>>,
    /// The inline-flow path's render.
    flow: Mutex<Option<Arc<FlowRender>>>,
}

impl Clone for ParagraphRenderCache {
    fn clone(&self) -> Self {
        Self {
            plain: Mutex::new(self.plain.lock().ok().and_then(|cache| cache.clone())),
            flow: Mutex::new(self.flow.lock().ok().and_then(|cache| cache.clone())),
        }
    }
}

impl std::fmt::Debug for ParagraphRenderCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ParagraphRenderCache")
    }
}

/// The text, highlights and links a text-only paragraph renders with.
///
/// They are a pure function of the paragraph's children and the style they
/// are rendered under, yet every frame rebuilt them: the paragraph's text was
/// re-concatenated and copied into a fresh `SharedString`, and its marks
/// merged into highlights through `combine_highlights` once per child. On a
/// scroll that was ~8% of the frame for nothing. Streamed fades change every
/// frame and are layered on afterwards; reference links are resolved
/// afterwards too, since a definition can arrive later in the document.
struct ParagraphRender {
    style: RenderStyle,
    text: SharedString,
    highlights: Vec<(Range<usize>, InlineHighlight)>,
    /// Links as written, before reference resolution.
    links: Vec<(Range<usize>, LinkMark)>,
    /// What the view's link hook made of each link as written, `None` for a
    /// link drawn as plain text. The highlights depend on it, so the cache
    /// holds only while the hook still answers the same.
    replaced: Vec<Option<LinkMark>>,
}

impl ParagraphRender {
    /// The links drawn as links, resolved and replaced.
    fn drawn_links(&self) -> Vec<(Range<usize>, LinkMark)> {
        self.links
            .iter()
            .zip(&self.replaced)
            .filter_map(|((range, _), link)| Some((range.clone(), link.clone()?)))
            .collect()
    }
}

/// The runs of text a paragraph with inline code, objects or images renders
/// with, the inline-flow counterpart of [`ParagraphRender`].
///
/// Every frame rebuilt them as well, and on a long paragraph that rebuild
/// was ~15% of a frame that changed nothing. Only the text is kept: objects
/// and images are built every frame, since a paragraph has few of them and
/// they are drawn through the view's image resolver and Markdown extensions,
/// which cannot be compared. Fades, range backgrounds, the reveal and host
/// foregrounds are layered on every frame, as on the plain path.
struct FlowRender {
    style: RenderStyle,
    /// The paragraph's text, split at each object and image, in order.
    texts: Vec<FlowText>,
    /// Each text link as written, with what the view's link hook made of
    /// it; see [`ParagraphRender::replaced`].
    links: Vec<(LinkMark, Option<LinkMark>)>,
}

impl FlowRender {
    fn is_current(&self, node_cx: &NodeContext, cx: &App) -> bool {
        self.style.is_current(node_cx, cx)
            && self
                .links
                .iter()
                .all(|(link, replaced)| node_cx.link(link, cx) == *replaced)
    }
}

/// The text before an object or image, or after the last one.
///
/// Its highlights and links are shared with the flow items of every frame
/// that draws them as they are, and through those with the flow's layout
/// key, which then finds them unchanged by pointer.
#[derive(Default)]
struct FlowText {
    /// The child this text ends at, an object or image; `None` for the text
    /// after the last one. The ending child's state holds the text; the
    /// paragraph's state holds the last.
    end: Option<usize>,
    text: SharedString,
    highlights: Arc<[(Range<usize>, InlineHighlight)]>,
    /// The links drawn as links, resolved and replaced.
    links: Arc<[(Range<usize>, LinkMark)]>,
}

/// What a paragraph's render depends on besides its children and links: the
/// view's style, and the theme's monospace font and background, which a code
/// span's font and a mark's text color come from.
struct RenderStyle {
    style: Arc<TextViewStyle>,
    mono_font: SharedString,
    background: Hsla,
}

impl RenderStyle {
    fn new(node_cx: &NodeContext, cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            style: node_cx.render.style.clone(),
            mono_font: theme.tokens.typography.mono.clone(),
            background: theme.tokens.colors.background,
        }
    }

    /// Whether what was rendered under this style can be drawn under
    /// `node_cx` as it is.
    fn is_current(&self, node_cx: &NodeContext, cx: &App) -> bool {
        let theme = cx.theme();
        (Arc::ptr_eq(&self.style, &node_cx.render.style) || *self.style == *node_cx.render.style)
            && self.mono_font == theme.tokens.typography.mono
            && self.background == theme.tokens.colors.background
    }
}

impl PartialEq for Paragraph {
    fn eq(&self, other: &Self) -> bool {
        self.span == other.span && self.children == other.children
    }
}

impl Paragraph {
    pub(crate) fn new(text: String) -> Self {
        Self {
            span: None,
            children: vec![InlineNode::new(&text)],
            state: Arc::new(Mutex::new(InlineState::default())),
            render_cache: ParagraphRenderCache::default(),
        }
    }

    /// The text, highlights and (unresolved) links of a text-only paragraph,
    /// from the cache when the style has not changed since they were built.
    fn plain_render(
        &self,
        node_cx: &NodeContext,
        cx: &App,
    ) -> (
        SharedString,
        Vec<(Range<usize>, InlineHighlight)>,
        Vec<(Range<usize>, LinkMark)>,
    ) {
        if let Ok(cache) = self.render_cache.plain.lock()
            && let Some(cached) = cache.as_ref()
            && cached.style.is_current(node_cx, cx)
            && cached
                .links
                .iter()
                .zip(&cached.replaced)
                .all(|((_, link), replaced)| node_cx.link(link, cx) == *replaced)
        {
            return (
                cached.text.clone(),
                foreground_highlights(
                    cached.highlights.clone(),
                    &cached.text,
                    0,
                    node_cx.foregrounds(self.leaf_key()),
                ),
                cached.drawn_links(),
            );
        }

        let mut text = String::new();
        let mut highlights: Vec<(Range<usize>, InlineHighlight)> = vec![];
        let mut links: Vec<(Range<usize>, LinkMark)> = vec![];
        let mut replaced = vec![];
        let mut offset = 0;
        for inline_node in &self.children {
            let text_len = inline_node.text.len();
            text.push_str(&inline_node.text);
            let mut node_highlights = vec![];
            for (range, style) in &inline_node.marks {
                let inner_range = (offset + range.start)..(offset + range.end);
                let mut highlight = mark_highlight(style, node_cx, cx);
                if let Some(link_mark) = style.link.clone() {
                    let link = node_cx.link(&link_mark, cx);
                    if link.is_some() {
                        highlight.style.color = Some(node_cx.render.style.link());
                        highlight.style.underline = Some(link_underline(&node_cx.render.style));
                    }
                    links.push((inner_range.clone(), link_mark));
                    replaced.push(link);
                }
                node_highlights.push((inner_range, highlight));
            }
            append_node_highlights(&mut highlights, node_highlights);
            offset += text_len;
        }
        let text = SharedString::from(text);
        let render = Arc::new(ParagraphRender {
            style: RenderStyle::new(node_cx, cx),
            text: text.clone(),
            highlights: highlights.clone(),
            links,
            replaced,
        });
        let links = render.drawn_links();
        if let Ok(mut cache) = self.render_cache.plain.lock() {
            *cache = Some(render);
        }
        let highlights =
            foreground_highlights(highlights, &text, 0, node_cx.foregrounds(self.leaf_key()));
        (text, highlights, links)
    }

    pub(super) fn selected_text(&self) -> String {
        let mut text = String::new();

        for c in self.children.iter() {
            let Ok(state) = c.state.lock() else {
                continue;
            };
            if let Some(selection) = &state.selection {
                text.push_str(&state.text[selection.start..selection.end]);
            }
            if let Some(custom) = &c.custom
                && c.custom_selection.lock().is_ok_and(|selected| *selected)
            {
                text.push_str(custom.as_text());
            }
        }

        if let Ok(state) = self.state.lock()
            && let Some(selection) = &state.selection
        {
            text.push_str(&state.text[selection.start..selection.end]);
        }

        text
    }

    /// Map the current rendered selection to its exact Markdown source range.
    pub(super) fn selected_source_range(&self) -> SourceRangeSelection {
        let mut selected = SourceRangeSelection::Unselected;
        let mut run: Vec<(usize, &InlineNode)> = Vec::new();
        let mut offset = 0;
        let mut pending_images: Vec<Option<Span>> = Vec::new();
        let mut enters_image = true;

        let include_run = |state: &Arc<Mutex<InlineState>>,
                           run: &[(usize, &InlineNode)]|
         -> (SourceRangeSelection, RunSelection) {
            let Ok(state) = state.lock() else {
                return (SourceRangeSelection::Unmapped, RunSelection::default());
            };
            let Some(selection) = state.selection else {
                return (SourceRangeSelection::Unselected, RunSelection::default());
            };
            if selection.start >= selection.end {
                return (SourceRangeSelection::Unselected, RunSelection::default());
            }

            let mut run_selection = RunSelection {
                at_start: selection.start == 0,
                at_end: selection.end >= state.text.len(),
                ..Default::default()
            };
            let mut mapped = SourceRangeSelection::Unselected;
            let mut rendered_end = selection.start;
            for (start, child) in run {
                let end = start + child.text.len();
                let lo = selection.start.max(*start);
                let hi = selection.end.min(end);
                if lo >= hi {
                    continue;
                }
                run_selection.emitted = true;
                if lo > rendered_end {
                    return (SourceRangeSelection::Unmapped, run_selection);
                }
                let Some(range) = child.selected_source_range((lo - start)..(hi - start)) else {
                    return (SourceRangeSelection::Unmapped, run_selection);
                };
                mapped.merge(SourceRangeSelection::Mapped(range));
                rendered_end = rendered_end.max(hi);
            }
            if rendered_end < selection.end {
                (SourceRangeSelection::Unmapped, run_selection)
            } else {
                (mapped, run_selection)
            }
        };

        let merge_images = |selected: &mut SourceRangeSelection, images: &mut Vec<Option<Span>>| {
            for span in images.drain(..) {
                selected.merge(
                    span.map(|span| SourceRangeSelection::Mapped(span.start..span.end))
                        .unwrap_or(SourceRangeSelection::Unmapped),
                );
            }
        };

        for child in &self.children {
            if child.custom.is_some() {
                let (run_range, run_selection) = include_run(&child.state, &run);
                if run_selection.emitted && run_selection.at_start {
                    merge_images(&mut selected, &mut pending_images);
                }
                selected.merge(run_range);

                match child.custom_selection.lock() {
                    Ok(value) if *value => {
                        if run.is_empty() || (run_selection.emitted && run_selection.at_end) {
                            merge_images(&mut selected, &mut pending_images);
                        }
                        selected.merge(
                            child
                                .custom
                                .as_ref()
                                .and_then(MarkdownNode::source_range)
                                .map(SourceRangeSelection::Mapped)
                                .unwrap_or(SourceRangeSelection::Unmapped),
                        );
                        enters_image = true;
                    }
                    Ok(_) => enters_image = false,
                    Err(_) => {
                        selected.merge(SourceRangeSelection::Unmapped);
                        enters_image = false;
                    }
                }
                pending_images.clear();
                run.clear();
                offset = 0;
                continue;
            }
            if let Some(image) = &child.image {
                let run_before = !run.is_empty();
                let (run_range, run_selection) = include_run(&child.state, &run);
                if run_selection.emitted && run_selection.at_start {
                    merge_images(&mut selected, &mut pending_images);
                }
                selected.merge(run_range);
                if run_before {
                    enters_image = run_selection.emitted && run_selection.at_end;
                }
                if enters_image {
                    pending_images.push(image.span);
                } else {
                    pending_images.clear();
                }
                run.clear();
                offset = 0;
                continue;
            }
            run.push((offset, child));
            offset += child.text.len();
        }

        let (trailing_range, trailing) = include_run(&self.state, &run);
        if trailing.emitted && trailing.at_start {
            merge_images(&mut selected, &mut pending_images);
        }
        selected.merge(trailing_range);
        if !trailing.emitted
            && enters_image
            && !matches!(selected, SourceRangeSelection::Unselected)
        {
            merge_images(&mut selected, &mut pending_images);
        }
        selected
    }

    /// Reconstruct the Markdown source for the current selection.
    ///
    /// Mirrors [`selected_text`](Self::selected_text), but emits Markdown
    /// instead of the rendered text, using each inline node's `marks` (see
    /// [`reconstruct_markdown`]).
    ///
    /// Selection offsets index an `InlineState.text`, and one such state spans
    /// *several* children: [`Paragraph::render`] concatenates children until it
    /// hits an inline image, stores that run in the image child's state, then
    /// starts over; whatever follows the last image is stored in `self.state`.
    /// So walk the children in the same runs and map each selected byte back to
    /// the child it was rendered from — mapping against a single child's text
    /// would attribute the same offsets to children in other runs.
    ///
    /// An image has no selection of its own, so it is emitted when the
    /// selection runs into it: reaching the end of the run before it, and
    /// starting at the beginning of the run after it. A paragraph that begins
    /// or ends with an image has no run on that side, which counts as reaching
    /// it.
    pub(super) fn selected_source(&self) -> String {
        self.selected_markdown().finish()
    }

    /// How many styles the selection within this paragraph takes in.
    pub(super) fn selection_styles(&self) -> SelectionStyles {
        self.selected_markdown().styles()
    }

    /// The selection as Markdown pieces, before their marks are serialized;
    /// see [`selected_source`](Self::selected_source).
    fn selected_markdown(&self) -> MarkdownSource {
        let mut source = MarkdownSource::default();
        let mut pending_images: Vec<String> = Vec::new();
        let mut run: Vec<(usize, &InlineNode)> = Vec::new();
        let mut offset = 0;
        let mut enters_image = true;

        for child in self.children.iter() {
            if child.custom.is_some() {
                let selected = emit_run(&child.state, &run, &mut pending_images, &mut source);
                let object_selected = child
                    .custom_selection
                    .lock()
                    .is_ok_and(|selected| *selected);
                if object_selected {
                    if run.is_empty() || (selected.emitted && selected.at_end) {
                        source.push_images(&pending_images);
                    }
                    source.push_object(child);
                }
                pending_images.clear();
                enters_image = object_selected;
                run.clear();
                offset = 0;
                continue;
            }
            let Some(image) = &child.image else {
                run.push((offset, child));
                offset += child.text.len();
                continue;
            };

            // The run before an image is stored in that image's own state.
            let run_before = !run.is_empty();
            let selected = emit_run(&child.state, &run, &mut pending_images, &mut source);
            if run_before {
                enters_image = selected.emitted && selected.at_end;
            }
            if enters_image {
                pending_images.push(image_markdown(image));
            } else {
                pending_images.clear();
            }

            run.clear();
            offset = 0;
        }

        let trailing = emit_run(&self.state, &run, &mut pending_images, &mut source);
        // Trailing images have no run after them to flush them.
        if !trailing.emitted && enters_image && !source.is_empty() {
            source.push_images(&pending_images);
        }

        source
    }

    pub(super) fn text(&self) -> String {
        let mut text = String::new();
        for node in self.children.iter() {
            text.push_str(&node.text);
        }
        text
    }

    /// See [`BlockNode::take_reference_links`].
    fn take_reference_links(&mut self, other: &Self) -> bool {
        fn take(link: &mut Option<LinkMark>, other: &Option<LinkMark>) -> bool {
            let (Some(link), Some(other)) = (link, other) else {
                return false;
            };
            let changed = link.identifier.is_some()
                && link.identifier == other.identifier
                && (link.url != other.url || link.title != other.title);
            if changed {
                *link = other.clone();
            }
            changed
        }

        let mut changed = false;
        for (child, other) in self.children.iter_mut().zip(&other.children) {
            for ((_, mark), (_, other)) in child.marks.iter_mut().zip(&other.marks) {
                changed |= take(&mut mark.link, &other.link);
            }
            if let (Some(image), Some(other)) = (&mut child.image, &other.image) {
                changed |= take(&mut image.link, &other.link);
            }
        }
        changed
    }

    /// Synchronously clear the selection stored in every inline state.
    ///
    /// Mirrors the [`selected_text`](Self::selected_text) traversal.
    pub(super) fn has_selection(&self) -> bool {
        self.children.iter().any(|c| {
            c.state.lock().is_ok_and(|state| state.selection.is_some())
                || c.custom_selection.lock().is_ok_and(|selected| *selected)
        }) || self
            .state
            .lock()
            .is_ok_and(|state| state.selection.is_some())
    }

    fn for_each_state(&self, visit: &mut impl FnMut(usize)) {
        visit(super::inline::state_key(&self.state));
        for child in self.children.iter() {
            visit(super::inline::state_key(&child.state));
            visit(child.custom_selection_key());
        }
    }

    pub(super) fn clear_selection(&self) {
        for c in self.children.iter() {
            if let Ok(mut selected) = c.custom_selection.lock() {
                *selected = false;
            }
            if let Ok(mut state) = c.state.lock() {
                state.selection = None;
            }
        }

        if let Ok(mut state) = self.state.lock() {
            state.selection = None;
        }
    }
}

/// A table: rows of cell paragraphs and per-column alignment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    pub(crate) children: Vec<TableRow>,
    pub(crate) column_aligns: Vec<ColumnumnAlign>,
    pub(crate) span: Option<Span>,
    /// The [`TableData`] handed to the `table_actions` hook, kept between
    /// frames; see [`Table::cached_table_data`].
    pub(crate) table_data_cache: TableDataCache,
    pub(crate) column_widths_cache: TableColumnWidthsCache,
}

/// Derived state, invisible to `Debug` and equality.
///
/// A clone carries what was cached so far: a parsed table does not change
/// after parsing (cell mutations only touch selection state, which
/// [`TableData`] does not read), so a clone has the same data.
/// [`BlockNode::take_reference_links`] is the exception, and starts it over.
/// Streaming reparses deep-clone the document on every append, and an empty
/// clone made every table rebuild.
#[derive(Default)]
pub(crate) struct TableDataCache(Mutex<Option<Arc<TableData>>>);

impl Clone for TableDataCache {
    fn clone(&self) -> Self {
        let cached = self.0.lock().ok().and_then(|cache| cache.clone());
        Self(Mutex::new(cached))
    }
}

impl PartialEq for TableDataCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for TableDataCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TableDataCache")
    }
}

/// Like `TableDataCache`, derived widths survive clones of an unchanged
/// parsed table. A newly parsed table starts with an empty cache.
#[derive(Default)]
pub(crate) struct TableColumnWidthsCache(Mutex<Option<Arc<TableColumnWidths>>>);

impl Clone for TableColumnWidthsCache {
    fn clone(&self) -> Self {
        let cached = self.0.lock().ok().and_then(|cache| cache.clone());
        Self(Mutex::new(cached))
    }
}

impl PartialEq for TableColumnWidthsCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for TableColumnWidthsCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TableColumnWidthsCache")
    }
}

fn text_system_id(window: &Window) -> usize {
    std::rc::Rc::as_ptr(window.text_system()) as usize
}

struct TableColumnWidths {
    /// Identity of the window text system the widths were measured with.
    /// `WindowTextSystem` is `Rc`-shared and the cache must stay `Send`, so
    /// only its address is kept.
    text_system: usize,
    /// The styles the header row and the body rows render with.
    text_styles: TableTextStyles,
    rem_size: Pixels,
    mono_family: SharedString,
    inline_code: HighlightStyle,
    strong: HighlightStyle,
    /// Maxima from ordinary text only. Custom cells may shrink after an update.
    widths: Vec<f32>,
    custom_cells: Vec<(usize, usize)>,
}

/// The text styles table rows render with: the window's, refined by
/// `style.table` on the frame, `style.table_head` on the header row and
/// `style.table_cell` on every cell, in the order the elements apply them.
#[derive(Clone, PartialEq)]
struct TableTextStyles {
    head: gpui::TextStyle,
    body: gpui::TextStyle,
    head_refinement: TextStyleRefinement,
    body_refinement: TextStyleRefinement,
}

impl TableTextStyles {
    fn new(style: &TextViewStyle, window: &Window) -> Self {
        let mut body_refinement = style.table().text.clone();
        let mut head_refinement = body_refinement.clone();
        head_refinement.refine(&style.table_head().text);
        head_refinement.refine(&style.table_cell().text);
        body_refinement.refine(&style.table_cell().text);
        let mut head = window.text_style();
        let mut body = head.clone();
        head.refine(&head_refinement);
        body.refine(&body_refinement);
        Self {
            head,
            body,
            head_refinement,
            body_refinement,
        }
    }

    fn row(&self, row_ix: usize) -> &gpui::TextStyle {
        if row_ix == 0 { &self.head } else { &self.body }
    }

    fn row_refinement(&self, row_ix: usize) -> &TextStyleRefinement {
        if row_ix == 0 {
            &self.head_refinement
        } else {
            &self.body_refinement
        }
    }
}

/// Plain snapshot of a rendered Markdown table, passed to the
/// [`crate::text::TextView::table_actions`] hook.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableData {
    /// First table row (header cells) as plain text.
    pub headers: Vec<String>,
    /// Rows after the header as plain text cells. May be ragged while
    /// a table is still streaming in.
    pub rows: Vec<Vec<String>>,
    /// The table serialized back to GFM pipe-table Markdown, alignments kept.
    pub markdown: String,
    /// Byte range of the table in the Markdown source, for callers that need
    /// to map the table back to the document.
    ///
    /// Not needed to keep element ids apart: the actions row is wrapped in its
    /// own identified element, so plain ids like `"copy"` are already scoped
    /// per table.
    pub span: Option<Range<usize>>,
}

impl Table {
    /// A table of `rows` (one paragraph per cell) with the column alignments.
    pub fn new(rows: Vec<Vec<Paragraph>>, column_aligns: Vec<ColumnumnAlign>) -> Self {
        Self {
            children: rows
                .into_iter()
                .map(|row| TableRow {
                    children: row
                        .into_iter()
                        .map(|children| TableCell {
                            children,
                            align: ColumnumnAlign::None,
                        })
                        .collect(),
                })
                .collect(),
            column_aligns,
            ..Default::default()
        }
    }

    /// The rows, each an iterator over its cells' paragraphs.
    pub fn rows(&self) -> impl Iterator<Item = impl Iterator<Item = &Paragraph>> {
        self.children
            .iter()
            .map(|row| row.children.iter().map(|cell| &cell.children))
    }

    /// The alignment of each column.
    pub fn column_aligns(&self) -> &[ColumnumnAlign] {
        &self.column_aligns
    }

    pub(crate) fn column_align(&self, index: usize) -> ColumnumnAlign {
        self.column_aligns.get(index).copied().unwrap_or_default()
    }

    /// Serialize the table back to GFM pipe-table Markdown (`| a | b |`),
    /// preserving column alignments. Cell newlines collapse to spaces and
    /// `|` is escaped so rows stay intact.
    ///
    /// Mirrors [`table_selected_source`], which does the same for the selected
    /// cells only.
    pub(crate) fn to_markdown(&self) -> String {
        let mut lines: Vec<String> = Vec::with_capacity(self.children.len() + 1);

        for (row_ix, row) in self.children.iter().enumerate() {
            let cells: Vec<String> = row
                .children
                .iter()
                .map(|cell| {
                    cell.children
                        .to_markdown()
                        .trim()
                        .replace('\n', " ")
                        .replace('|', "\\|")
                })
                .collect();
            lines.push(format!("| {} |", cells.join(" | ")));

            // The Markdown delimiter row carries the column alignments and must
            // follow the header row.
            if row_ix == 0 {
                let aligns: Vec<String> = (0..row.children.len())
                    .map(|ix| {
                        match self.column_align(ix) {
                            ColumnumnAlign::None | ColumnumnAlign::Left => ":--",
                            ColumnumnAlign::Center => ":-:",
                            ColumnumnAlign::Right => "--:",
                        }
                        .to_string()
                    })
                    .collect();
                lines.push(format!("| {} |", aligns.join(" | ")));
            }
        }

        lines.join("\n")
    }

    /// Snapshot of this table for the [`crate::text::TextView::table_actions`]
    /// hook.
    pub(crate) fn table_data(&self) -> TableData {
        let row_text = |row: &TableRow| {
            row.children
                .iter()
                .map(|cell| cell.children.text().trim().to_string())
                .collect::<Vec<_>>()
        };

        TableData {
            headers: self.children.first().map(row_text).unwrap_or_default(),
            rows: self.children.iter().skip(1).map(row_text).collect(),
            markdown: self.to_markdown(),
            span: self.span.map(|span| span.start..span.end),
        }
    }

    /// [`Self::table_data`], built on the first render and reused by later
    /// ones: serializing every cell and the whole table back to Markdown on
    /// every scroll or stream frame is wasted work, and a parsed table does
    /// not change after parsing (a reparse builds a new one, or starts the
    /// cache over).
    pub(super) fn cached_table_data(&self) -> Arc<TableData> {
        if let Ok(cache) = self.table_data_cache.0.lock()
            && let Some(cached) = cache.as_ref()
        {
            return cached.clone();
        }

        let data = Arc::new(self.table_data());
        if let Ok(mut cache) = self.table_data_cache.0.lock() {
            *cache = Some(data.clone());
        }
        data
    }
}

/// The alignment of a table column.
#[derive(Debug, Default, Copy, Clone, PartialEq)]
pub enum ColumnumnAlign {
    /// No alignment in the delimiter row (`---`); renders like `Left`.
    #[default]
    None,
    Left,
    Center,
    Right,
}

impl From<mdast::AlignKind> for ColumnumnAlign {
    fn from(value: mdast::AlignKind) -> Self {
        match value {
            mdast::AlignKind::None => ColumnumnAlign::None,
            mdast::AlignKind::Left => ColumnumnAlign::Left,
            mdast::AlignKind::Center => ColumnumnAlign::Center,
            mdast::AlignKind::Right => ColumnumnAlign::Right,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TableRow {
    pub children: Vec<TableCell>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TableCell {
    pub children: Paragraph,
    /// The cell's own alignment, which only HTML has. `None` follows the column.
    pub align: ColumnumnAlign,
}

impl Paragraph {
    pub(crate) fn take(&mut self) -> Paragraph {
        std::mem::replace(
            self,
            Paragraph {
                span: None,
                children: vec![],
                state: Arc::new(Mutex::new(InlineState::default())),
                render_cache: ParagraphRenderCache::default(),
            },
        )
    }

    pub(crate) fn is_image(&self) -> bool {
        false
    }

    pub(crate) fn set_span(&mut self, span: Span) {
        self.span = Some(span);
    }

    pub(crate) fn push_str(&mut self, text: &str) {
        self.children.push(
            InlineNode::new(text.to_string()).marks(vec![(0..text.len(), TextMark::default())]),
        );
        self.invalidate_render_cache();
    }

    /// Appends an inline run.
    pub fn push(&mut self, text: InlineNode) {
        self.children.push(text);
        self.invalidate_render_cache();
    }

    /// The inline runs.
    pub fn children(&self) -> &[InlineNode] {
        &self.children
    }

    /// Marks this paragraph as a leaf of an external editor: while a
    /// [`collect_leaf_geometry`](super::editor_host::collect_leaf_geometry)
    /// scope is active, it reports its geometry under `key` and paints the
    /// decorations given for `key`. Rekeying detaches runtime state from clones.
    pub fn with_leaf_key(mut self, key: u64) -> Self {
        set_leaf_key(&mut self.state, key);
        self
    }

    pub(crate) fn push_image(&mut self, image: ImageNode) {
        self.children.push(InlineNode::image(image));
        self.invalidate_render_cache();
    }

    /// The children changed, so what was derived from them is stale.
    fn invalidate_render_cache(&mut self) {
        self.render_cache = ParagraphRenderCache::default();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.children.is_empty()
            || self
                .children
                .iter()
                .all(|node| node.text.is_empty() && node.image.is_none())
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.children.extend(other.children);
        self.invalidate_render_cache();
    }
}

#[derive(Debug, Clone)]
pub struct CodeBlock {
    lang: Option<SharedString>,
    meta: Option<SharedString>,
    state: Arc<Mutex<InlineState>>,
    highlight_cache: Arc<Mutex<Option<CachedCodeBlockHighlights>>>,
    /// Rendered UTF-8 byte spans of the code paired with their exact Markdown
    /// source spans.
    pub(crate) source_segments: Vec<SourceSegment>,
    pub span: Option<Span>,
}

/// Cached highlight styles for a code block, keyed by the highlighter that
/// produced them.
struct CachedCodeBlockHighlights {
    highlighter: Arc<CodeBlockHighlighterFn>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
}

impl std::fmt::Debug for CachedCodeBlockHighlights {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedCodeBlockHighlights")
            .field("styles", &self.styles)
            .finish_non_exhaustive()
    }
}

impl PartialEq for CodeBlock {
    fn eq(&self, other: &Self) -> bool {
        self.lang == other.lang
            && self.meta == other.meta
            && self.code() == other.code()
            && self.span == other.span
    }
}

impl CodeBlock {
    /// Get the language of the code block.
    pub fn lang(&self) -> Option<SharedString> {
        self.lang.clone()
    }

    /// The rest of the fence's info string after the language, when any.
    pub fn meta(&self) -> Option<SharedString> {
        self.meta.clone()
    }

    /// Sets the fence's info string after the language. It is kept for
    /// round trips and is not rendered.
    pub fn with_meta(mut self, meta: Option<SharedString>) -> Self {
        self.meta = meta;
        self
    }

    /// Marks this code block as a leaf of an external editor, like
    /// [`Paragraph::with_leaf_key`]. Rekeying detaches runtime state from clones.
    pub fn with_leaf_key(mut self, key: u64) -> Self {
        set_leaf_key(&mut self.state, key);
        self
    }

    /// Get the code content of the code block.
    pub fn code(&self) -> SharedString {
        self.state
            .lock()
            .map(|state| state.text.clone())
            .unwrap_or_default()
    }

    /// Builds a code block that is not tied to a parsed document.
    ///
    /// [`crate::TextView::code_block_highlighter`] hands a `&CodeBlock` to the
    /// highlighter it is given, so anyone writing one needs a way to build a
    /// block to exercise it against.
    pub fn from_code(code: impl Into<SharedString>, lang: Option<impl Into<SharedString>>) -> Self {
        Self::new(code.into(), lang.map(Into::into), None::<Span>)
    }

    /// A code block of `code` in `lang`.
    pub fn new(
        code: SharedString,
        lang: Option<SharedString>,
        span: Option<impl Into<Span>>,
    ) -> Self {
        let state = Arc::new(Mutex::new(InlineState::default()));
        if let Ok(mut state) = state.lock() {
            state.set_text(code);
        }

        Self {
            lang,
            meta: None,
            state,
            highlight_cache: Arc::new(Mutex::new(None)),
            source_segments: vec![],
            span: span.map(|s| s.into()),
        }
    }

    pub(crate) fn source_segments(mut self, source_segments: Vec<SourceSegment>) -> Self {
        self.source_segments = source_segments;
        self
    }

    /// The address of the state the code's text is painted from.
    pub(super) fn state_key(&self) -> usize {
        super::inline::state_key(&self.state)
    }

    #[cfg(test)]
    pub(crate) fn set_selection(&self, selection: Range<usize>) {
        if let Ok(mut state) = self.state.lock() {
            state.selection = Some(selection.into());
        }
    }

    pub(super) fn selected_source_range(&self) -> SourceRangeSelection {
        let Ok(state) = self.state.lock() else {
            return SourceRangeSelection::Unmapped;
        };
        let Some(selection) = state.selection else {
            return SourceRangeSelection::Unselected;
        };
        if selection.start >= selection.end {
            return SourceRangeSelection::Unselected;
        }
        source_range_for_segments(&self.source_segments, selection.start..selection.end)
            .map(SourceRangeSelection::Mapped)
            .unwrap_or(SourceRangeSelection::Unmapped)
    }

    fn highlighted_styles(
        &self,
        highlighter: &Arc<CodeBlockHighlighterFn>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if let Ok(cache) = self.highlight_cache.lock()
            && let Some(cache) = cache.as_ref()
            && Arc::ptr_eq(&cache.highlighter, highlighter)
        {
            return cache.styles.clone();
        }

        let code_len = self.code().len();
        let styles = highlighter(self)
            .into_iter()
            .filter(|(range, _)| range.start <= range.end && range.end <= code_len)
            .collect::<Vec<_>>();
        if let Ok(mut cache) = self.highlight_cache.lock() {
            *cache = Some(CachedCodeBlockHighlights {
                highlighter: highlighter.clone(),
                styles: styles.clone(),
            });
        }
        styles
    }

    pub(super) fn selected_text(&self) -> String {
        let mut text = String::new();
        if let Ok(state) = self.state.lock()
            && let Some(selection) = &state.selection
        {
            text.push_str(&state.text[selection.start..selection.end]);
        }
        text
    }

    /// Markdown source for the current selection.
    ///
    /// The selected code is wrapped in a fenced code block carrying the block's
    /// language, so a selected code block round-trips as Markdown (e.g.
    /// ```` ```rust\n…\n``` ````) instead of pasting as bare, unfenced text.
    /// A partial selection is still emitted as a valid fenced block.
    pub(super) fn selected_source(&self) -> String {
        let code = self.selected_text();
        if code.is_empty() {
            return String::new();
        }
        let lang = self.lang.clone().unwrap_or_default();
        // Trim trailing newlines so the closing fence sits on its own line
        // directly after the last code line (no blank line before it).
        let code = code.trim_end_matches('\n');
        fenced_code(&lang, code)
    }

    pub(super) fn text(&self) -> String {
        self.state
            .lock()
            .map(|state| state.text.to_string())
            .unwrap_or_default()
    }

    /// Synchronously clear the selection stored in the inline state.
    ///
    /// Mirrors the [`selected_text`](Self::selected_text) traversal.
    pub(super) fn has_selection(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.selection.is_some())
    }

    pub(super) fn clear_selection(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.selection = None;
        }
    }

    fn render(
        &self,
        options: &NodeRenderOptions,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = &node_cx.render.style;
        let leaf_key = self.span.map(|span| TextLeafKey::block(span.start));
        // The language sits quietly in the top-right corner, where custom
        // actions go instead when the caller provides them; the top padding
        // keeps the first line clear of it. Like the actions, it stays out of
        // the scrolled content so it holds its corner.
        let lang_label = self
            .lang()
            .filter(|lang| !lang.is_empty() && node_cx.render.code_block_actions.is_none())
            .map(|lang| {
                div()
                    .absolute()
                    .top(px(7.))
                    .right_3()
                    .font_family(cx.theme().tokens.typography.sans.clone())
                    .text_size(cx.theme().tokens.typography.xs.size)
                    .line_height(px(16.))
                    .text_color(style.muted_foreground())
                    .child(lang)
            });

        let scroll_x = matches!(style.code_block().overflow.x, Some(Overflow::Scroll));
        let scroll_y = matches!(style.code_block().overflow.y, Some(Overflow::Scroll));
        let code = Inline::new(
            self.state.clone(),
            vec![],
            fade_highlights(
                node_cx
                    .render
                    .code_block_highlighter
                    .as_ref()
                    .map(|highlighter| self.highlighted_styles(highlighter))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(range, style)| (range, InlineHighlight::from(style)))
                    .collect(),
                node_cx.stream_fades(leaf_key),
            ),
            node_cx.link_click_handler.clone(),
        )
        .range_backgrounds(node_cx.range_backgrounds(leaf_key).to_vec())
        .reveal(node_cx.reveal_at(leaf_key, 0, self.code().len()));
        // In a block the code is only ever as wide as the block, so lines
        // that don't wrap would paint past its edge with nothing to scroll.
        // As the only item of a flex row, the code is at least as wide as its
        // longest line and still fills the block.
        let unwrapped = scroll_x && style.code_block().text.white_space == Some(WhiteSpace::Nowrap);
        let block = div()
            .w_full()
            .min_w_0()
            .px_4()
            .pt(if lang_label.is_some() {
                px(28.)
            } else {
                px(14.)
            })
            .pb(px(14.))
            .bg(style.code_background())
            .border_1()
            .border_color(style.border())
            .font_family(cx.theme().tokens.typography.mono.clone())
            .text_size(cx.theme().tokens.typography.mono_md.size)
            .line_height(relative(1.6))
            .relative()
            .refine_style(&style.code_block())
            .when(unwrapped, |this| this.flex())
            .child(if unwrapped {
                div().flex_grow_1().child(code).into_any_element()
            } else {
                code.into_any_element()
            });
        let actions = node_cx.render.code_block_actions.clone().map(|actions| {
            div()
                .id("actions")
                .absolute()
                .top_2()
                .right_2()
                .bg(style.code_background())
                .rounded(cx.theme().tokens.radius.md)
                .child(actions(&self, window, cx))
        });
        // The id scopes the caller's action ids per code block, so plain ids
        // like `"copy"` don't collide across blocks.
        let id = block_element_id("codeblock", self.span, options.ix);
        let block = if scroll_x || scroll_y {
            let scroll_handle = scroll_handle_for(
                block_element_id("codeblock-scroll", self.span, options.ix),
                node_cx,
                window,
                cx,
            );
            // Scroll mode is opted in by setting `style.code_block`'s
            // `overflow.x` or `overflow.y` to `Overflow::Scroll`.
            // The masks consume the wheel in the capture phase, so an ancestor
            // `gpui::list` doesn't scroll on the same event. Masks, scrollbar
            // and actions are siblings of the scrolled block, so they stay
            // pinned to the viewport instead of moving with the code, and
            // stay out of the content size: absolute children count toward
            // it, and actions inset less than the padding would make every
            // block scroll sideways by the difference.
            //
            // Sideways the block clips instead of scrolling: gpui turns a
            // plain wheel's vertical lines into horizontal scrolling of an
            // `overflow_x_scroll` element, taking the wheel from the view
            // around it. The horizontal mask scrolls it on horizontal deltas
            // only (shift and a wheel give those), as it does a table.
            let block = block.id("scroll").track_scroll(&scroll_handle);
            div()
                .id(id.clone())
                .w_full()
                .min_w_0()
                .relative()
                .child(if scroll_x {
                    block.overflow_x_hidden()
                } else {
                    block
                })
                .when(scroll_x, |this| {
                    this.child(ScrollableMask::new(Axis::Horizontal, &scroll_handle).id(
                        block_element_id("codeblock-scroll-x", self.span, options.ix),
                    ))
                })
                .when(scroll_y, |this| {
                    this.child(ScrollableMask::new(Axis::Vertical, &scroll_handle).id(id))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .child(Scrollbar::vertical(&scroll_handle)),
                        )
                })
                .children(actions)
                .children(lang_label)
                .into_any_element()
        } else {
            // Without actions nothing under the block needs element state.
            match actions {
                Some(actions) => block.id(id).child(actions).into_any_element(),
                None => block.children(lang_label).into_any_element(),
            }
        };

        gapped(
            block,
            if options.is_last {
                rems(0.)
            } else {
                style.paragraph_gap()
            },
        )
    }
}

/// Render configuration that decides how a document lays out, shared by the
/// live view and synchronous measurement so a new layout-affecting setting has
/// one definition.
#[derive(Default, Clone)]
pub(crate) struct DocumentRenderConfig {
    pub(crate) style: Arc<TextViewStyle>,
    /// Draws each code block's corner actions; `None` shows the language there.
    /// Measurement substitutes a hook that draws nothing, keeping the corner
    /// reserved without running the application's renderer.
    pub(crate) code_block_actions: Option<Arc<CodeBlockActionsFn>>,
    pub(crate) code_block_highlighter: Option<Arc<CodeBlockHighlighterFn>>,
    /// Draws the action row below each table. That row is part of the
    /// layout, so synchronous measurement runs it too.
    pub(crate) table_actions: Option<Arc<TableActionsFn>>,
    pub(crate) image_source: Option<Arc<ImageSourceFn>>,
}

impl DocumentRenderConfig {
    /// The render context for this configuration, with the per-frame fields
    /// left at their defaults.
    pub(super) fn to_node_context(
        &self,
        markdown_extensions: Arc<MarkdownExtensions>,
    ) -> NodeContext {
        NodeContext {
            markdown_extensions,
            render: self.clone(),
            ..Default::default()
        }
    }
}

/// A context for rendering nodes, contains link references.
#[derive(Default, Clone)]
pub(crate) struct NodeContext {
    /// The byte offset of the node in the original markdown text.
    /// Used for incremental updates.
    pub(crate) offset: usize,
    /// The document's link definitions, shared with the parsed document that
    /// holds them; `None` when it defines none, so building a context every
    /// frame does not allocate.
    pub(crate) link_refs: Option<Arc<HashMap<SharedString, LinkMark>>>,
    /// The footnotes of the Markdown document being parsed; empty otherwise.
    pub(crate) footnotes: super::format::markdown::Footnotes,
    pub(crate) render: DocumentRenderConfig,
    pub(crate) link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    /// Replaces each link before it is drawn; links are kept as written when
    /// `None`.
    pub(crate) link_hook: Option<Arc<LinkFn>>,
    pub(crate) task_toggle_handler: Option<Arc<TaskToggleHandlerFn>>,
    pub(crate) markdown_extensions: Arc<MarkdownExtensions>,
    /// Custom blocks of a synchronous measurement; see [`MeasurementSink`].
    pub(crate) measure: Option<Arc<MeasurementSink>>,
    /// This frame's streamed fade-in, when any text is still fading.
    pub(crate) stream_fade: Option<Arc<StreamFadeFrame>>,
    /// The application's range highlights, when there are any.
    pub(crate) range_highlights: Option<Arc<RangeHighlightFrame>>,
    /// Render-local glyph colors supplied by an external editor, keyed by leaf.
    pub(crate) foregrounds: Option<Arc<HashMap<u64, Vec<(Range<usize>, Hsla)>>>>,
    /// The line being scrolled into view, when there is one.
    pub(crate) reveal: Option<RevealRequest>,
    /// The font size the text view inherits this frame, or zero when not
    /// resolved; read it through `body_font_size`.
    pub(crate) body_font_size: Pixels,
}

impl NodeContext {
    /// The link drawn for `link` as written: the definition a reference link
    /// names (or `link` itself), as the view's link hook replaces it. `None`
    /// draws the link as plain text.
    pub(crate) fn link(&self, link: &LinkMark, cx: &App) -> Option<LinkMark> {
        let resolved = link
            .identifier
            .as_ref()
            .and_then(|identifier| self.link_refs.as_ref()?.get(identifier))
            .unwrap_or(link);
        let Some(hook) = &self.link_hook else {
            return Some(resolved.clone());
        };
        let replaced = hook(
            &Link {
                url: resolved.url.clone(),
                title: resolved.title.clone(),
            },
            cx,
        )?;
        Some(LinkMark {
            url: replaced.url,
            identifier: None,
            title: replaced.title,
        })
    }

    fn foregrounds(&self, key: Option<u64>) -> &[(Range<usize>, Hsla)] {
        key.and_then(|key| self.foregrounds.as_ref()?.get(&key))
            .map_or(&[], Vec::as_slice)
    }

    fn image_source(&self, image: &ImageNode) -> ImageSource {
        let Some(resolve) = &self.render.image_source else {
            return image.source();
        };
        match resolve(&image.url) {
            // The document's own URL, returned as it came, is the default
            // source: a `data:` URL is still decoded in place, which GPUI's
            // resource loader cannot do.
            ImageSource::Resource(gpui::Resource::Uri(uri)) if uri == image.url => image.source(),
            source => source,
        }
    }

    /// Records a reference-link definition for [`Self::link`] to resolve.
    pub(super) fn add_ref(&mut self, identifier: SharedString, link: LinkMark) {
        Arc::make_mut(self.link_refs.get_or_insert_with(Default::default)).insert(identifier, link);
    }

    /// The fade ranges of the text leaf `key`, in its rendered byte space.
    fn stream_fades(&self, key: Option<TextLeafKey>) -> &[(Range<usize>, f32)] {
        match (&self.stream_fade, key) {
            (Some(frame), Some(key)) => frame.fades(key).unwrap_or_default(),
            _ => &[],
        }
    }

    /// The range highlight backgrounds of the text leaf `key`, in its
    /// rendered byte space.
    fn range_backgrounds(&self, key: Option<TextLeafKey>) -> &[(Range<usize>, RangePaint)] {
        match (&self.range_highlights, key) {
            (Some(frame), Some(key)) => frame.backgrounds(key),
            _ => &[],
        }
    }

    /// The pending reveal, when it starts in the text leaf `key` between
    /// `start` and `end`, rebased to `start`.
    fn reveal_at(&self, key: Option<TextLeafKey>, start: usize, end: usize) -> Option<RevealAt> {
        self.reveal.as_ref()?.at(key, start, end)
    }
}

impl PartialEq for NodeContext {
    fn eq(&self, other: &Self) -> bool {
        self.link_refs == other.link_refs && self.render.style == other.render.style
        // Note: render.code_block_actions, render.table_actions,
        // render.image_source, markdown_extensions and the measurement fields
        // are intentionally not compared (closures can't be compared)
    }
}

/// The text color with more contrast against a highlight composited over the
/// theme background (WCAG relative luminance).
fn mark_text_color(highlight: Hsla, background: Hsla) -> Hsla {
    fn channel(value: f32) -> f32 {
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }
    let rgb = background.to_rgb().blend(highlight.to_rgb());
    let luminance = 0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b);
    // Contrast with black is (L + 0.05) / 0.05 and with white 1.05 / (L + 0.05);
    // they are equal where (L + 0.05)^2 = 0.0525.
    if (luminance + 0.05) * (luminance + 0.05) > 0.0525 {
        gpui::black()
    } else {
        gpui::white()
    }
}

/// The highlight a text mark renders with. The link decoration is applied by
/// the caller, which also has to record the link range.
pub(crate) fn mark_highlight(mark: &TextMark, node_cx: &NodeContext, cx: &App) -> InlineHighlight {
    let mut highlight = HighlightStyle::default();
    if mark.bold {
        highlight.font_weight = Some(FontWeight::BOLD);
        highlight = highlight.highlight(node_cx.render.style.strong_highlight());
    }
    if mark.italic {
        highlight.font_style = Some(FontStyle::Italic);
    }
    if mark.strikethrough {
        highlight.strikethrough = Some(gpui::StrikethroughStyle {
            thickness: gpui::px(1.),
            ..Default::default()
        });
    }
    if mark.underline {
        highlight.underline = Some(gpui::UnderlineStyle {
            thickness: gpui::px(1.),
            ..Default::default()
        });
    }
    let mut font_family = None;
    if mark.code {
        highlight = highlight.highlight(node_cx.render.style.inline_code_highlight());
        let style = node_cx.render.style.inline_code_style();
        highlight = highlight.highlight(HighlightStyle {
            color: style.text.color,
            font_weight: style.text.font_weight,
            font_style: style.text.font_style,
            underline: style.text.underline,
            strikethrough: style.text.strikethrough,
            ..Default::default()
        });
        font_family = Some(
            style
                .text
                .font_family
                .clone()
                .unwrap_or_else(|| cx.theme().tokens.typography.mono.clone()),
        );
    }
    if let Some(color) = mark.highlight {
        highlight.background_color = Some(color);
        // Set the text color with the background, as the HTML standard's
        // `mark { background: yellow; color: black }` does, so a light
        // highlight stays readable in a dark theme.
        // A transparent mark leaves the underlying surface unchanged. Keep
        // its inherited foreground, including on custom-colored surfaces.
        if color.a > 0.0 {
            highlight.color = Some(mark_text_color(color, cx.theme().tokens.colors.background));
        }
    }
    let font_size_scale = match (mark.code, mark.script) {
        (true, Some(_)) => Some(0.875 * 0.75),
        (true, None) => Some(0.875),
        (false, Some(_)) => Some(0.75),
        (false, None) => None,
    };
    let baseline_shift_em = match mark.script {
        Some(TextScript::Super) => Some(0.5),
        Some(TextScript::Sub) => Some(-0.25),
        None => None,
    };
    InlineHighlight {
        style: highlight,
        font_family,
        font_size_scale,
        code_style: mark
            .code
            .then(|| node_cx.render.style.inline_code_style().clone()),
        baseline_shift_em,
    }
}

fn append_node_highlights(
    highlights: &mut Vec<(Range<usize>, InlineHighlight)>,
    node_highlights: Vec<(Range<usize>, InlineHighlight)>,
) {
    // Nodes occupy disjoint byte ranges, so normally only their own marks
    // overlap. Preserve merging for caller-provided marks extending past a node.
    if highlights.last().is_some_and(|(last, _)| {
        node_highlights
            .iter()
            .any(|(range, _)| !range.is_empty() && range.start < last.end)
    }) {
        *highlights = combine_highlights(std::mem::take(highlights), node_highlights);
    } else {
        highlights.extend(combine_highlights([], node_highlights));
    }
}

impl Paragraph {
    /// The highlights over [`Self::text`], for measuring the paragraph with
    /// the runs it renders with. Link colors are left out: they do not move
    /// glyphs.
    fn inline_highlights(
        &self,
        node_cx: &NodeContext,
        cx: &App,
    ) -> Vec<(Range<usize>, InlineHighlight)> {
        let mut highlights = vec![];
        let mut offset = 0;
        for inline_node in &self.children {
            let node_highlights = inline_node
                .marks
                .iter()
                .map(|(range, mark)| {
                    (
                        (offset + range.start)..(offset + range.end),
                        mark_highlight(mark, node_cx, cx),
                    )
                })
                .collect::<Vec<_>>();
            append_node_highlights(&mut highlights, node_highlights);
            offset += inline_node.text.len();
        }
        highlights
    }

    /// `fade_key` names this paragraph's text for the streamed fade-in and
    /// for range highlights; the owning block supplies it because a heading
    /// or table cell paragraph carries no span of its own.
    fn render(
        &self,
        fade_key: Option<TextLeafKey>,
        node_cx: &NodeContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let fades = node_cx.stream_fades(fade_key);
        let backgrounds = node_cx.range_backgrounds(fade_key);

        if self.should_render_inline_flow() {
            return InlineFlow::new(
                self.element_id(fade_key),
                self.inline_flow_items(fade_key, fades, backgrounds, node_cx, cx),
                node_cx.link_click_handler.clone(),
            )
            .editor_key(self.leaf_key())
            .into_any_element();
        }

        // Text alone is one `Inline`, which needs no box of its own, and its
        // text, highlights and links are cached across frames. A paragraph
        // with an image always takes the flow above.
        let (text, highlights, links) = self.plain_render(node_cx, cx);
        // An editor leaf is laid out even when empty, so the editor gets
        // a line box for the caret.
        if text.is_empty() && self.leaf_key().is_none() {
            return div().into_any_element();
        }
        let highlights = fade_highlights(highlights, &slice_fades(fades, 0, text.len()));
        let backgrounds = slice_backgrounds(backgrounds, 0, text.len());
        let reveal = node_cx.reveal_at(fade_key, 0, text.len());
        if let Ok(mut state) = self.state.lock() {
            state.set_text(text);
        }
        Inline::new(
            self.state.clone(),
            links,
            highlights,
            node_cx.link_click_handler.clone(),
        )
        .range_backgrounds(backgrounds)
        .reveal(reveal)
        .into_any_element()
    }

    /// The element id of this paragraph when it needs one: an inline flow,
    /// whose objects are accessibility nodes, or an image, whose element
    /// state is its animation. The leaf key is unique per paragraph in a
    /// parsed Markdown document. The HTML parser records no spans, so its
    /// paragraphs fall back to an id derived from their own render state:
    /// sharing one name mounted every span-less flow under the same id, and
    /// the flows read each other's cached layout.
    fn element_id(&self, fade_key: Option<TextLeafKey>) -> ElementId {
        match fade_key {
            Some(key) => ElementId::from(key),
            None => ElementId::NamedInteger(
                "p".into(),
                Arc::as_ptr(&self.state) as *const () as usize as u64,
            ),
        }
    }

    /// The key an external editor gave this leaf, if any.
    fn leaf_key(&self) -> Option<u64> {
        self.state.lock().ok().and_then(|state| state.editor_key)
    }

    fn should_render_inline_flow(&self) -> bool {
        let has_image = self.children.iter().any(|child| child.image.is_some());
        // Images are inline content: they stand on the baseline of a line,
        // as a browser draws `<img>`, so even a lone image has the line's
        // room below the baseline under it (#4787), and several share a
        // line, as words do. The plain path draws a bare image box.
        // A script mark needs the flow too: a plain `Inline` is one
        // `StyledText`, and its runs cannot change font size or baseline.
        self.children.iter().any(|child| child.custom.is_some())
            || has_image
            || self.children.iter().any(|child| {
                child
                    .marks
                    .iter()
                    .any(|(_, mark)| mark.code || mark.script.is_some())
            })
    }

    /// The items an inline flow lays out for this paragraph. The text comes
    /// from [`FlowRender`]; objects, images and what changes every frame are
    /// added to it here. A text with nothing layered on it takes the cached
    /// highlights and links themselves, not copies.
    fn inline_flow_items(
        &self,
        leaf_key: Option<TextLeafKey>,
        fades: &[(Range<usize>, f32)],
        backgrounds: &[(Range<usize>, RangePaint)],
        node_cx: &NodeContext,
        cx: &mut App,
    ) -> Vec<InlineFlowItem> {
        let render = self.flow_render(node_cx, cx);
        let mut items = Vec::new();
        // Where the next text starts in the paragraph's whole rendered text,
        // which is the byte space the fade and background ranges use.
        let mut consumed = 0;

        for flow_text in &render.texts {
            let ending = flow_text.end.map(|ix| &self.children[ix]);
            let state = ending.map_or(&self.state, |child| &child.state);
            // An object's state is given the text before it even when there
            // is none.
            if (!flow_text.text.is_empty() || ending.is_some_and(|child| child.custom.is_some()))
                && let Ok(mut state) = state.lock()
            {
                state.set_text(flow_text.text.clone());
            }
            if !flow_text.text.is_empty() {
                let text_end = consumed + flow_text.text.len();
                items.push(InlineFlowItem::Text {
                    state: state.clone(),
                    text: flow_text.text.clone(),
                    links: flow_text.links.clone(),
                    highlights: fade_highlights(
                        flow_text.highlights.clone(),
                        &slice_fades(fades, consumed, text_end),
                    ),
                    backgrounds: slice_backgrounds(backgrounds, consumed, text_end),
                    reveal: node_cx.reveal_at(leaf_key, consumed, text_end),
                });
                consumed = text_end;
            }

            let Some(child) = ending else {
                continue;
            };
            if let Some(node) = &child.custom {
                let mut object_style = HighlightStyle::default();
                let mut object_link = None;
                for (_, mark) in &child.marks {
                    object_style = object_style.highlight(mark_highlight(mark, node_cx, cx).style);
                    if let Some(link) = mark.link.as_ref().and_then(|link| node_cx.link(link, cx)) {
                        object_link = Some(link);
                        object_style.color = Some(node_cx.render.style.link());
                        object_style.underline = Some(link_underline(&node_cx.render.style));
                    }
                }
                let rendered_node = node.clone();
                let extensions = node_cx.markdown_extensions.clone();
                items.push(InlineFlowItem::Object {
                    text: node.shared_text(),
                    accessibility_label: node.shared_accessibility_name(),
                    id: node.source_range().map_or(items.len(), |range| range.start),
                    renderer: Arc::new(move |context, window, cx| {
                        extensions.render_inline(&rendered_node, context, window, cx)
                    }),
                    selected: child.custom_selection.clone(),
                    style: object_style,
                    link: object_link,
                });
                consumed += child.text.len();
            } else if let Some(image) = &child.image {
                items.push(InlineFlowItem::Image {
                    source: node_cx.image_source(image),
                    link: image.link.as_ref().and_then(|link| node_cx.link(link, cx)),
                    title: image.title(),
                    alt: image.alt.clone().unwrap_or_default(),
                    width: image.width,
                    height: image.height,
                    vertical_align: image.vertical_align,
                    span: image.span.map(|span| span.start..span.end),
                });
            }
        }

        let foregrounds = node_cx.foregrounds(self.leaf_key());
        if !foregrounds.is_empty() {
            let mut offset = 0;
            for item in &mut items {
                match item {
                    InlineFlowItem::Text {
                        text, highlights, ..
                    } => {
                        *highlights =
                            foreground_highlights(highlights.clone(), text, offset, foregrounds);
                        offset += text.len();
                    }
                    InlineFlowItem::Object { style, .. } => {
                        let end = offset + '\u{FFFC}'.len_utf8();
                        if let Some((_, color)) = foregrounds
                            .iter()
                            .rev()
                            .find(|(range, _)| range.start <= offset && end <= range.end)
                        {
                            style.color = Some(*color);
                        }
                        offset = end;
                    }
                    InlineFlowItem::Image { .. } => offset += '\u{FFFC}'.len_utf8(),
                }
            }
        }
        items
    }

    /// The text of this paragraph's inline flow, from the cache while what it
    /// was built under still holds.
    fn flow_render(&self, node_cx: &NodeContext, cx: &App) -> Arc<FlowRender> {
        let cached = self
            .render_cache
            .flow
            .lock()
            .ok()
            .and_then(|cache| cache.clone());
        if let Some(cached) = cached
            && cached.is_current(node_cx, cx)
        {
            return cached;
        }

        let mut texts = Vec::new();
        let mut written = Vec::new();
        let mut text = String::new();
        let mut highlights: Vec<(Range<usize>, InlineHighlight)> = vec![];
        let mut links: Vec<(Range<usize>, LinkMark)> = vec![];
        let mut offset = 0;
        for (ix, inline_node) in self.children.iter().enumerate() {
            if inline_node.custom.is_some() {
                // An object with no text before it leaves the marks so far
                // to the text after it.
                texts.push(if text.is_empty() {
                    FlowText {
                        end: Some(ix),
                        ..Default::default()
                    }
                } else {
                    FlowText {
                        end: Some(ix),
                        text: std::mem::take(&mut text).into(),
                        highlights: std::mem::take(&mut highlights).into(),
                        links: std::mem::take(&mut links).into(),
                    }
                });
                offset = 0;
                continue;
            }
            text.push_str(&inline_node.text);
            if inline_node.image.is_some() {
                texts.push(FlowText {
                    end: Some(ix),
                    text: std::mem::take(&mut text).into(),
                    highlights: std::mem::take(&mut highlights).into(),
                    links: std::mem::take(&mut links).into(),
                });
                offset = 0;
                continue;
            }

            let mut node_highlights = vec![];
            for (range, style) in &inline_node.marks {
                let inner_range = (offset + range.start)..(offset + range.end);
                let mut highlight = mark_highlight(style, node_cx, cx);
                if let Some(link_mark) = &style.link {
                    let link = node_cx.link(link_mark, cx);
                    if let Some(link) = &link {
                        highlight.style.color = Some(node_cx.render.style.link());
                        highlight.style.underline = Some(link_underline(&node_cx.render.style));
                        links.push((inner_range.clone(), link.clone()));
                    }
                    written.push((link_mark.clone(), link));
                }
                node_highlights.push((inner_range, highlight));
            }
            append_node_highlights(&mut highlights, node_highlights);
            offset += inline_node.text.len();
        }
        texts.push(FlowText {
            end: None,
            text: text.into(),
            highlights: highlights.into(),
            links: links.into(),
        });

        let render = Arc::new(FlowRender {
            style: RenderStyle::new(node_cx, cx),
            texts,
            links: written,
        });
        if let Ok(mut cache) = self.render_cache.flow.lock() {
            *cache = Some(render.clone());
        }
        render
    }
}

/// The element id of a block that needs one, from `kind` and the block's
/// source start, which is unique across a parsed Markdown document. The HTML
/// parser records no spans, so its blocks fall back to their index among
/// their siblings: unique among them, though not across nesting levels.
fn block_element_id(kind: &'static str, span: Option<Span>, ix: usize) -> ElementId {
    (kind, span.map_or(ix, |span| span.start)).into()
}

/// The scroll handle of a block that scrolls its overflow.
///
/// Measurement never paints or scrolls, so it gets a handle of its own rather
/// than registering keyed window state and an observer on the measuring view.
fn scroll_handle_for(
    key: ElementId,
    node_cx: &NodeContext,
    window: &mut Window,
    cx: &mut App,
) -> ScrollHandle {
    if node_cx.measure.is_some() {
        return ScrollHandle::default();
    }
    window
        .use_keyed_state(key, cx, |_, _| ScrollHandle::default())
        .read(cx)
        .clone()
}

/// A link's underline: a hairline in a translucent link color, so a run of
/// links reads as text first and as links second.
fn link_underline(style: &TextViewStyle) -> gpui::UnderlineStyle {
    gpui::UnderlineStyle {
        thickness: px(1.),
        color: Some(style.link().opacity(0.4)),
        ..Default::default()
    }
}

/// The font size the blocks inherit, which heading sizes and the spacing of
/// lists, tables and rules are proportional to (like CSS `em`), so a compact
/// 14px view and a 16px document keep the same rhythm.
///
/// Resolved once per frame into the context; a context built without it
/// (as in tests) resolves it from the window.
fn body_font_size(node_cx: &NodeContext, window: &Window) -> Pixels {
    if node_cx.body_font_size > Pixels::ZERO {
        node_cx.body_font_size
    } else {
        window.text_style().font_size.to_pixels(window.rem_size())
    }
}

/// A heading's `(size scale, line height, section gap)`, the size relative to
/// the body text and the gap above it relative to the heading itself.
/// Hierarchy comes from weight rather than size: every level is semibold and
/// the sizes step down gently from the body.
fn heading_metrics(level: u8) -> (f32, f32, f32) {
    match level {
        1 => (1.8, 1.25, 1.1),
        2 => (4. / 3., 1.35, 1.6),
        3 => (17. / 15., 1.35, 1.4),
        4 => (1., 1.35, 1.4),
        5 => (14. / 15., 1.35, 1.4),
        _ => (13. / 15., 1.35, 1.4),
    }
}

/// The gap below a heading, relative to the heading's size.
const HEADING_BOTTOM_GAP: f32 = 0.35;

/// The size a heading renders at, including one a caller's heading
/// refinement pins, which its gaps follow.
fn heading_size(level: u8, node_cx: &NodeContext, window: &Window) -> Pixels {
    node_cx
        .render
        .style
        .heading(level)
        .text
        .font_size
        .map_or_else(
            || body_font_size(node_cx, window) * heading_metrics(level).0,
            |size| size.to_pixels(window.rem_size()),
        )
}

/// The room above and below a horizontal rule.
fn rule_space(body_font_size: Pixels) -> Pixels {
    body_font_size * 1.6
}

/// The gap below a block: a paragraph gap, unless nothing follows it.
fn block_gap(options: &NodeRenderOptions, style: &TextViewStyle) -> Rems {
    if options.in_list || options.is_last {
        rems(0.)
    } else {
        style.paragraph_gap()
    }
}

/// `block` with `gap` below it. The box only exists to hold the padding,
/// so a block with no gap below it is returned as is.
fn gapped(block: AnyElement, gap: Rems) -> AnyElement {
    if gap.is_zero() {
        block
    } else {
        div().pb(gap).child(block).into_any_element()
    }
}

/// The fade ranges overlapping `start..end`, rebased to start at `start`.
fn slice_fades(
    fades: &[(Range<usize>, f32)],
    start: usize,
    end: usize,
) -> Vec<(Range<usize>, f32)> {
    slice_ranges(fades, start, end, |range, fade_out| (range, *fade_out))
}

/// The range highlight backgrounds overlapping `start..end`, rebased to
/// start at `start`.
fn slice_backgrounds(
    backgrounds: &[(Range<usize>, RangePaint)],
    start: usize,
    end: usize,
) -> Vec<(Range<usize>, RangePaint)> {
    slice_ranges(backgrounds, start, end, |range, paint| (range, *paint))
}

/// A table column's cell widths for layout, excluding the divider after it.
struct TableColumn {
    /// The width that fits the content on its widest line.
    max: f32,
    /// The width below which the column stops shrinking.
    min: f32,
    divider: f32,
}

/// Horizontal padding of a table cell: `px_3` unless `style.table_cell`
/// sets it.
fn table_cell_padding_x(style: &TextViewStyle, rem_size: Pixels) -> f32 {
    let padding = &style.table_cell().padding;
    let side = |length: Option<DefiniteLength>| match length {
        Some(DefiniteLength::Absolute(length)) => f32::from(length.to_pixels(rem_size)),
        _ => CELL_PAD_PX / 2.,
    };
    side(padding.left) + side(padding.right)
}

const CELL_PAD_PX: f32 = 24.0; // px_3 horizontal padding
const CELL_MIN_PX: f32 = 48.0;
const CELL_BORDER_PX: f32 = 1.0; // border_r_1 drawn by every column but the last

/// The max-content width of every table column: the widest cell line,
/// shaped with the runs the cell renders with, plus the cell's padding and
/// border. Never capped: a cap would clip overflowing text *and* leave it
/// outside the scrollable width, making it unreachable.
fn measure_table_columns(
    table: &Table,
    col_count: usize,
    node_cx: &NodeContext,
    window: &mut Window,
    cx: &mut App,
) -> Vec<f32> {
    let text_styles = TableTextStyles::new(&node_cx.render.style, window);
    let rem_size = window.rem_size();
    let mono_family = cx.theme().tokens.typography.mono.clone();
    let inline_code = node_cx.render.style.inline_code_highlight();
    let strong = node_cx.render.style.strong_highlight();
    let cached = table.column_widths_cache.0.lock().ok().and_then(|cache| {
        cache
            .as_ref()
            .filter(|cached| {
                cached.widths.len() == col_count
                    && cached.text_styles == text_styles
                    && cached.rem_size == rem_size
                    && cached.mono_family == mono_family
                    && cached.inline_code == inline_code
                    && cached.strong == strong
                    && cached.text_system == text_system_id(window)
            })
            .cloned()
    });
    let measured = cached.unwrap_or_else(|| {
        let (widths, custom_cells) =
            measure_table_text_columns(table, col_count, &text_styles, node_cx, window, cx);
        let measured = Arc::new(TableColumnWidths {
            text_system: text_system_id(window),
            text_styles: text_styles.clone(),
            rem_size,
            mono_family,
            inline_code,
            strong,
            widths,
            custom_cells,
        });
        if let Ok(mut cache) = table.column_widths_cache.0.lock() {
            *cache = Some(measured.clone());
        }
        measured
    });

    // Resource-backed cells must be measured again, even when their text is
    // unchanged. Keep callbacks outside the cache lock and do not retain their
    // widths: a loaded image or a plugin can get narrower as well as wider.
    let mut col_w = measured.widths.clone();
    for &(row_ix, ix) in &measured.custom_cells {
        let cell = &table.children[row_ix].children[ix];
        let items = cell.children.inline_flow_items(None, &[], &[], node_cx, cx);
        let style = text_styles.row_refinement(row_ix).clone();
        let width = window.with_text_style(Some(style), |window| {
            super::inline_flow::intrinsic_width(&items, window, cx)
        });
        let border = if ix + 1 < col_count {
            CELL_BORDER_PX
        } else {
            0.
        };
        col_w[ix] = col_w[ix].max(f32::from(width) + CELL_PAD_PX + border);
    }
    col_w
}

// The first measurement still visits all ordinary cells. This cache avoids
// repeating that work; it is not a budget for the initial table layout.
fn measure_table_text_columns(
    table: &Table,
    col_count: usize,
    text_styles: &TableTextStyles,
    node_cx: &NodeContext,
    window: &mut Window,
    cx: &mut App,
) -> (Vec<f32>, Vec<(usize, usize)>) {
    let mut col_w = vec![CELL_MIN_PX; col_count];
    let mut custom_cells = Vec::new();
    for (row_ix, row) in table.children.iter().enumerate() {
        let text_style = text_styles.row(row_ix);
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        for (ix, cell) in row.children.iter().enumerate() {
            let Some(slot) = col_w.get_mut(ix) else {
                continue;
            };
            if cell
                .children
                .children
                .iter()
                .any(|node| node.custom.is_some() || node.image.is_some())
            {
                custom_cells.push((row_ix, ix));
                continue;
            }
            let text = cell.children.text();
            let highlights = cell.children.inline_highlights(node_cx, cx);
            let mut w = 0.0_f32;
            let mut line_start = 0;
            for line in text.split('\n') {
                let start = line_start + (line.len() - line.trim_start().len());
                let line_end = line_start + line.len();
                line_start = line_end + 1;
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let end = start + line.len();
                let line_highlights = highlights
                    .iter()
                    .filter_map(|(range, highlight)| {
                        let clipped = range.start.max(start)..range.end.min(end);
                        (clipped.start < clipped.end).then(|| {
                            (
                                clipped.start - start..clipped.end - start,
                                highlight.clone(),
                            )
                        })
                    })
                    .collect::<Vec<_>>();
                let mut line_w = gpui::Pixels::ZERO;
                for (range, scale) in
                    text_size_ranges(line.len(), &line_highlights, font_size, window.rem_size())
                {
                    let highlights = slice_ranges(
                        &line_highlights,
                        range.start,
                        range.end,
                        |range, highlight| (range, highlight.clone()),
                    );
                    let insets = code_insets(&highlights, font_size * scale, window.rem_size());
                    line_w += insets.left + insets.right;
                    let runs = text_runs(range.len(), text_style, &highlights);
                    line_w += window
                        .text_system()
                        .layout_line(&line[range], font_size * scale, &runs, None)
                        .width;
                }
                w = w.max(f32::from(line_w));
            }
            // Border-box widths, so the padding and border the cell draws
            // must leave the measured text its full width.
            let border = if ix + 1 < col_count {
                CELL_BORDER_PX
            } else {
                0.
            };
            *slot = slot.max(w + CELL_PAD_PX + border);
        }
    }
    (col_w, custom_cells)
}

impl Paragraph {
    fn to_markdown(&self) -> String {
        let mut source = MarkdownSource::default();
        for node in &self.children {
            if node.custom.is_some() {
                source.push_object(node);
            } else {
                source.push_text(&node.text, &node.marks, 0..node.text.len());
                if let Some(image) = &node.image {
                    source.push_str(&image_markdown(image));
                }
            }
        }
        let mut text = source.finish();
        text.push_str("\n\n");
        text
    }
}

impl BlockNode {
    /// Converts the node to markdown format.
    ///
    /// This is used to generate markdown for test.
    #[allow(dead_code)]
    pub(crate) fn to_markdown(&self) -> String {
        match self {
            BlockNode::Root { children, .. } => children
                .iter()
                .map(|child| child.to_markdown())
                .collect::<Vec<_>>()
                .join("\n\n"),
            BlockNode::Paragraph(paragraph) => paragraph.to_markdown(),
            BlockNode::Heading {
                level, children, ..
            } => {
                let hashes = "#".repeat(*level as usize);
                format!("{} {}", hashes, children.to_markdown())
            }
            BlockNode::Blockquote { children, .. } => {
                let content = children
                    .iter()
                    .map(|child| child.to_markdown())
                    .collect::<Vec<_>>()
                    .join("\n\n");

                content
                    .lines()
                    .map(|line| format!("> {}", line))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            BlockNode::Surface { name, children, .. } => {
                let content = children
                    .iter()
                    .map(|child| child.to_markdown())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                quoted_source(Some(name), &content)
            }
            BlockNode::List {
                children,
                ordered,
                start,
                ..
            } => children
                .iter()
                .enumerate()
                .map(|(i, child)| {
                    let prefix = if *ordered {
                        format!("{}. ", ordered_list_ordinal(*start, i))
                    } else {
                        "- ".to_string()
                    };
                    format!("{}{}", prefix, child.to_markdown())
                })
                .collect::<Vec<_>>()
                .join("\n"),
            BlockNode::ListItem {
                children, checked, ..
            } => {
                let checkbox = if let Some(checked) = checked {
                    if *checked { "[x] " } else { "[ ] " }
                } else {
                    ""
                };
                format!(
                    "{}{}",
                    checkbox,
                    children
                        .iter()
                        .map(|child| child.to_markdown())
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            }
            BlockNode::CodeBlock(code_block) => {
                let lang = code_block.lang.clone().unwrap_or_default();
                fenced_code(&lang, &code_block.code())
            }
            BlockNode::Table(table) => table.to_markdown(),
            BlockNode::Break { html, .. } => {
                if *html {
                    "<br>".to_string()
                } else {
                    "\n".to_string()
                }
            }
            BlockNode::HorizontalRule { .. } => "---".to_string(),
            BlockNode::Custom { node, .. } => node.to_markdown(),
            BlockNode::Definition {
                identifier,
                url,
                title,
                ..
            } => {
                if let Some(title) = title {
                    format!("[{}]: {} \"{}\"", identifier, url, title)
                } else {
                    format!("[{}]: {}", identifier, url)
                }
            }
            BlockNode::Unknown { .. } => "".to_string(),
        }
        .trim()
        .to_string()
    }
}

impl BlockNode {
    /// `task_toggle` is the view's task toggle handler with the event a click
    /// on the item's checkbox reports, when the checkbox should be clickable.
    #[allow(clippy::too_many_arguments)]
    fn render_list_item_row(
        content: AnyElement,
        ix: usize,
        options: NodeRenderOptions,
        checked: Option<bool>,
        task_toggle: Option<(Arc<TaskToggleHandlerFn>, TaskToggleEvent)>,
        style: &TextViewStyle,
        line_height: Pixels,
        indent: Pixels,
    ) -> Div {
        h_flex()
            .w_full()
            .min_w_0()
            .relative()
            .items_start()
            .content_start()
            .when(!options.todo && checked.is_none(), |this| {
                // The marker hangs in an indent column, right-aligned against
                // the text like an outside list marker, and steps back in
                // color so the item text leads.
                this.child(
                    div()
                        .flex_none()
                        .min_w(indent)
                        .pr(indent * 0.3)
                        .text_right()
                        .text_color(style.muted_foreground())
                        .refine_style(style.list_style())
                        .child(
                            list_item_prefix(
                                ix,
                                options.list_start,
                                options.ordered,
                                options.depth,
                            )
                            .trim_end()
                            .to_string(),
                        ),
                )
            })
            .when_some(checked, |this, checked| {
                // Todo list checkbox
                let check_svg = if style.is_dark() {
                    CHECK_SVG_DARK
                } else {
                    CHECK_SVG_LIGHT
                };
                this.child(
                    div()
                        .flex()
                        .mr_2()
                        .h(line_height)
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .flex()
                                .size(rems(0.9375))
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .border(px(1.5))
                                .border_color(
                                    style
                                        .list_style()
                                        .text
                                        .color
                                        .unwrap_or(style.muted_foreground()),
                                )
                                .when(checked, |this| {
                                    this.bg(style.link()).border_color(style.link()).child(
                                        img(Arc::new(Image::from_bytes(
                                            ImageFormat::Svg,
                                            check_svg.to_vec(),
                                        )))
                                        .size(rems(0.75)),
                                    )
                                }),
                        )
                        .map(|checkbox| match task_toggle {
                            Some((handler, event)) => checkbox
                                .id(("task-toggle", event.item_range().start))
                                .on_click(move |_, window, cx| {
                                    crate::TextSelection::end(window, cx);
                                    cx.stop_propagation();
                                    handler(&event, window, cx);
                                })
                                .into_any_element(),
                            None => checkbox.into_any_element(),
                        }),
                )
            })
            .child(
                div()
                    // Include the body in intrinsic width measurement, while
                    // still letting it shrink and wrap in a constrained row.
                    .flex_auto()
                    .min_w_0()
                    .overflow_hidden()
                    // A done task steps back so the open ones stand out.
                    .when(checked == Some(true), |this| {
                        this.text_color(style.muted_foreground())
                    })
                    .child(content),
            )
    }

    fn render_list_item(
        item: &BlockNode,
        ix: usize,
        options: NodeRenderOptions,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        match item {
            BlockNode::ListItem {
                children,
                spread,
                checked,
                task_marker,
                span,
            } => {
                let body = body_font_size(node_cx, window);
                let indent = body * 1.4;
                let task_toggle = match (&node_cx.task_toggle_handler, checked, span, task_marker) {
                    (Some(handler), Some(checked), Some(item), Some(marker)) => Some((
                        handler.clone(),
                        TaskToggleEvent::new(
                            !checked,
                            item.start..item.end,
                            marker.start..marker.end,
                        ),
                    )),
                    _ => None,
                };
                div()
                    .w_full()
                    .min_w_0()
                    // Items breathe a little apart, less than paragraphs do.
                    .when(ix > 0, |this| this.pt(body * 0.25))
                    .when(*spread, |this| this.child(div()))
                    .children({
                        let mut items: Vec<Div> = Vec::with_capacity(children.len());

                        // An item without content still shows its marker.
                        if children.is_empty() {
                            items.push(Self::render_list_item_row(
                                div().into_any_element(),
                                ix,
                                options,
                                *checked,
                                task_toggle.clone(),
                                &node_cx.render.style,
                                window.line_height(),
                                indent,
                            ));
                        }

                        for (child_ix, child) in children.iter().enumerate() {
                            match child {
                                BlockNode::Paragraph { .. } => {
                                    let continuation = child_ix > 0;
                                    let last_not_list = continuation
                                        && !matches!(
                                            children[child_ix - 1],
                                            BlockNode::List { .. }
                                        );

                                    let text = child.render_block(
                                        NodeRenderOptions {
                                            depth: options.depth + 1,
                                            todo: checked.is_some(),
                                            is_last: true,
                                            ..options
                                        },
                                        node_cx,
                                        window,
                                        cx,
                                    );

                                    // Continuation paragraph — stack vertically below
                                    // the previous row, indented to align with the text
                                    // column (past bullet/number prefix).
                                    if last_not_list {
                                        if let Some(preceding_row) = items.pop() {
                                            items.push(
                                                div().child(preceding_row).child(
                                                    div()
                                                        .w_full()
                                                        .pl(indent)
                                                        .overflow_hidden()
                                                        .child(text),
                                                ),
                                            );
                                            continue;
                                        }
                                    }

                                    // A paragraph after a nested sub-list still
                                    // belongs to this item: it takes no marker of
                                    // its own, but lines up with the item's text.
                                    if continuation {
                                        items.push(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .pl(indent)
                                                .overflow_hidden()
                                                .child(text),
                                        );
                                        continue;
                                    }

                                    items.push(Self::render_list_item_row(
                                        text,
                                        ix,
                                        options,
                                        *checked,
                                        task_toggle.clone(),
                                        &node_cx.render.style,
                                        window.line_height(),
                                        indent,
                                    ));
                                }
                                BlockNode::List { .. } => {
                                    items.push(div().ml(indent).child(child.render_block(
                                        NodeRenderOptions {
                                            depth: options.depth + 1,
                                            todo: checked.is_some(),
                                            is_last: true,
                                            ..options
                                        },
                                        node_cx,
                                        window,
                                        cx,
                                    )));
                                }
                                BlockNode::Root { .. }
                                | BlockNode::Heading { .. }
                                | BlockNode::Blockquote { .. }
                                | BlockNode::Surface { .. }
                                | BlockNode::CodeBlock(_)
                                | BlockNode::Custom { .. }
                                | BlockNode::Table(_)
                                | BlockNode::HorizontalRule { .. } => {
                                    let block = child.render_block(
                                        NodeRenderOptions {
                                            depth: options.depth + 1,
                                            todo: checked.is_some(),
                                            is_last: true,
                                            ..options
                                        },
                                        node_cx,
                                        window,
                                        cx,
                                    );

                                    if child_ix == 0 {
                                        items.push(Self::render_list_item_row(
                                            block,
                                            ix,
                                            options,
                                            *checked,
                                            task_toggle.clone(),
                                            &node_cx.render.style,
                                            window.line_height(),
                                            indent,
                                        ));
                                    } else {
                                        // Indent continuation blocks to align with a
                                        // nested sub-list (`ml(indent)`) and with
                                        // continuation paragraphs.
                                        items.push(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .pl(indent)
                                                .overflow_hidden()
                                                .child(block),
                                        );
                                    }
                                }
                                BlockNode::ListItem { .. }
                                | BlockNode::Break { .. }
                                | BlockNode::Definition { .. }
                                | BlockNode::Unknown => {}
                            }
                        }
                        items
                    })
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    /// Render a Markdown table.
    ///
    /// Columns are sized from the measured max-content width of their cells,
    /// so they line up and fit their content on proportional fonts and mixed
    /// scripts alike. The layout adapts to the frame:
    ///
    /// - Wider than the content: every column fits its content and the spare
    ///   width is shared in proportion to it.
    /// - Narrower: the narrow columns keep their full content width and only
    ///   the widest ones shrink and wrap, all down to one common width (see
    ///   [`Self::render_table_rows`]). Shrinking every column by the same
    ///   ratio would wrap the last word or character of a column that nearly
    ///   fits onto a line of its own.
    /// - Narrower than the column floors: the default layout clips, while
    ///   `style.table` overflow-x: scroll keeps the floors and scrolls
    ///   horizontally, so no content ever becomes unreachable.
    ///
    /// `white_space: nowrap` on `style.table_cell` composes like in CSS: the
    /// refinement keeps cell text on a single line, and the scroll layout
    /// raises the floors to the full content widths so the single-line
    /// columns never shrink.
    fn render_table(
        item: &BlockNode,
        options: &NodeRenderOptions,
        node_cx: &NodeContext,
        text_size: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        // A scrolling column stops shrinking (and the table starts to scroll)
        // at a floor scaled to its content: roughly the width at which the
        // text wraps to `CELL_WRAP_MAX_LINES` lines, clamped between the two
        // bounds so moderate columns can still wrap meaningfully while one
        // huge column cannot push the scroll threshold arbitrarily high.
        const CELL_WRAP_MAX_LINES: f32 = 2.0;
        const CELL_WRAP_MIN_PX: f32 = 160.0;
        const CELL_WRAP_MAX_PX: f32 = 480.0;
        const TABLE_BORDER_PX: f32 = 2.0; // the frame's border_1, left + right

        let table = match item {
            BlockNode::Table(table) => table,
            _ => return div().into_any_element(),
        };

        let style = &node_cx.render.style;
        let col_count = table
            .children
            .iter()
            .map(|row| row.children.len())
            .max()
            .unwrap_or(0);
        let col_w = measure_table_columns(table, col_count, node_cx, window, cx);
        let scroll = matches!(style.table().overflow.x, Some(Overflow::Scroll));
        let nowrap = style.table_cell().text.white_space == Some(WhiteSpace::Nowrap);
        let rem_size = window.rem_size();
        let wrap_min_px = f32::from(rems(4.).to_pixels(rem_size));
        // Widths were measured with the default cell padding.
        let padding_delta = table_cell_padding_x(style, rem_size) - CELL_PAD_PX;
        // Lengths are rounded to device pixels for layout. Round the content
        // widths up, or a column can lose the fraction of a pixel that keeps
        // its text on one line.
        let scale_factor = window.scale_factor();
        let device_ceil = |width: f32| (width * scale_factor).ceil() / scale_factor;
        let columns: Vec<TableColumn> = col_w
            .iter()
            .enumerate()
            .map(|(ix, &w)| {
                let w = w + padding_delta;
                let floor = if scroll && nowrap {
                    w
                } else if scroll {
                    (w / CELL_WRAP_MAX_LINES)
                        .clamp(CELL_WRAP_MIN_PX, CELL_WRAP_MAX_PX)
                        .min(w)
                } else {
                    w.min(wrap_min_px)
                };
                let divider = if ix + 1 < col_count {
                    CELL_BORDER_PX
                } else {
                    0.
                };
                let max = device_ceil(w - divider);
                TableColumn {
                    min: device_ceil(floor - divider).min(max),
                    max,
                    divider,
                }
            })
            .collect();

        let rows = Self::render_table_rows(table, &columns, node_cx, window, cx);
        let frame = StyleRefinement::default()
            .text_size(text_size)
            .bg(style
                .table_background()
                .unwrap_or(cx.theme().tokens.colors.surface))
            .border_1()
            .border_color(style.border())
            .refine_style(style.table());
        let body = if scroll {
            let scroll_handle = scroll_handle_for(
                block_element_id("table-scroll", table.span, options.ix),
                node_cx,
                window,
                cx,
            );
            let min_total_w = columns
                .iter()
                .map(|column| column.min + column.divider)
                .sum::<f32>()
                + TABLE_BORDER_PX;
            // Scroll viewport owns the visible frame, including any
            // caller-provided radius. Keeping the border here makes the
            // rounded frame stable while the wider row track moves below it.
            //
            // `horizontal_scroll_area` clips with `overflow_hidden` and
            // delegates the wheel to a sibling `ScrollableMask`, so the
            // gesture is locked to its starting axis and a horizontal swipe
            // is consumed before an ancestor scroller (`gpui::list` under
            // `TextView::scrollable`) can take its vertical component.
            horizontal_scroll_area(
                block_element_id("table", table.span, options.ix),
                &scroll_handle,
                &frame,
                // Row track sized to `max(viewport, column floors)`:
                // `min_w_full` fills the frame while the columns can still
                // shrink-to-fit (their text wrapping), the definite
                // `w(min_total_w)` keeps the floors once they are reached,
                // letting the track exceed the viewport and scroll.
                div().min_w_full().w(px(min_total_w)).children(rows),
            )
            .into_any_element()
        } else {
            div()
                // Scopes the row ids to this table, as the scroll area's id
                // does, so rows of two tables never share hover state.
                .id(block_element_id("table", table.span, options.ix))
                .w_full()
                .overflow_hidden()
                .refine_style(&frame)
                .children(rows)
                .into_any_element()
        };

        div()
            .pb(block_gap(options, style))
            .w_full()
            .child(body)
            // Custom actions row (e.g. copy / download) rendered below the
            // table. The hook's element spans full width; alignment is up to
            // the caller (e.g. `h_flex().justify_end()`). The gap keeps hover
            // backgrounds of the action buttons off the table border, and the
            // id scopes the caller's element ids per table, so plain ids like
            // `"copy"` don't collide across tables (same as code blocks).
            .children(node_cx.render.table_actions.clone().map(|f| {
                div()
                    .id(block_element_id("table-actions", table.span, options.ix))
                    .mt_1()
                    .child(f(&table.cached_table_data(), window, cx))
            }))
            .into_any_element()
    }

    /// Corner radii for the first and last table rows, derived from the
    /// frame radius in `style.table()`.
    ///
    /// GPUI clips children with a rectangular content mask, so a square row
    /// background (e.g. the header fill) pokes out of a rounded table frame
    /// at the corners. Rounding the first row's top and the last row's
    /// bottom corners to the frame radius — inset by the frame's 1px border
    /// sitting between frame and rows — keeps the row fills inside the
    /// frame. (A horizontally scrolled track can still meet the viewport
    /// corner with a square edge mid-scroll; only a rounded content mask
    /// could clip that, and gpui masks are rectangular.)
    fn table_row_corner_radii(style: &TextViewStyle, window: &Window) -> [Option<Pixels>; 4] {
        let rem_size = window.rem_size();
        let inset = |radius: Option<gpui::AbsoluteLength>| {
            radius.map(|radius| (radius.to_pixels(rem_size) - px(1.)).max(px(0.)))
        };
        let radii = &style.table().corner_radii;
        [
            inset(radii.top_left),
            inset(radii.top_right),
            inset(radii.bottom_left),
            inset(radii.bottom_right),
        ]
    }

    /// The table rows, each a flex row laid out on the same column grid.
    ///
    /// Every column is a cell plus slack beside it. A cell grows from zero up
    /// to its content width `max` and never below its floor `min`:
    /// flex layout grows all cells equally and freezes each one that reaches
    /// its content width, so the narrow columns fit their content and the
    /// widest ones share what is left. The slack grows only after every cell
    /// is frozen, so a frame wider than the content spreads the extra width
    /// in proportion to the columns, placed after, around or before the cell
    /// to follow the cell's alignment.
    ///
    /// A row with fewer cells than the table keeps empty cells in their
    /// place, so its columns line up with the other rows.
    fn render_table_rows(
        table: &Table,
        columns: &[TableColumn],
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        // The slack's share of the frame while any cell is still growing is
        // `SLACK_GROW / (cells * CELL_GROW)`, a negligible fraction of a
        // pixel. The slack factors still add up to `SLACK_GROW`: flex layout
        // hands out only that fraction of the free space when the factors
        // sum to less than one, and the slack must take all of it.
        const CELL_GROW: f32 = 1e6;
        const SLACK_GROW: f32 = 1.0;

        let style = &node_cx.render.style;
        let col_count = columns.len();
        let total_w = columns.iter().map(|column| column.max).sum::<f32>().max(1.);
        // The slack is part of the column, so it carries the cell's fill and
        // the column divider in the cell's border color.
        let mut slack_style = StyleRefinement::default();
        slack_style.background = style.table_cell().background.clone();
        slack_style.border_color = style.table_cell().border_color;
        let slack = |grow: f32| {
            div()
                .flex_basis(px(0.))
                .flex_grow(grow)
                .flex_shrink(0.)
                .border_color(style.border())
                .refine_style(&slack_style)
        };

        let row_count = table.children.len();
        let [top_left, top_right, bottom_left, bottom_right] =
            Self::table_row_corner_radii(style, window);
        let mut rows = Vec::with_capacity(row_count);
        let mut cell_ordinal = 0;
        for (row_ix, row) in table.children.iter().enumerate() {
            let mut cells = Vec::with_capacity(col_count * 2);
            for (ix, column) in columns.iter().enumerate() {
                let is_last_col = ix + 1 == col_count;
                let cell = row.children.get(ix);
                let align = match cell {
                    Some(cell) if cell.align != ColumnumnAlign::None => cell.align,
                    _ => table.column_align(ix),
                };
                let is_flow = || cell.is_some_and(|cell| cell.children.should_render_inline_flow());
                let content = cell.map(|cell| {
                    let fade_key = table
                        .span
                        .map(|span| TextLeafKey::table_cell(span.start, cell_ordinal));
                    cell_ordinal += 1;
                    cell.children.render(fade_key, node_cx, window, cx)
                });

                let grow = SLACK_GROW * column.max / total_w;
                let (lead, trail) = match align {
                    ColumnumnAlign::None | ColumnumnAlign::Left => (0., grow),
                    ColumnumnAlign::Center => (grow / 2., grow / 2.),
                    ColumnumnAlign::Right => (grow, 0.),
                };
                if lead > 0. {
                    cells.push(slack(lead).into_any_element());
                }
                cells.push(
                    TableCellElement(
                        div()
                            .flex_basis(px(0.))
                            .flex_grow(CELL_GROW)
                            .min_w(px(column.min))
                            .max_w(px(column.max))
                            .overflow_hidden()
                            // A cell grows to its row's height; its content
                            // is in the middle, as browsers draw `td`.
                            .flex()
                            .flex_col()
                            .justify_center()
                            // Align the content box, not its text: GPUI
                            // paints `text_align` with an offset that
                            // `TextLayout` hit-testing leaves out, so
                            // aligned text could not be selected where it
                            // shows. An inline flow places its own lines, and
                            // its box must keep the cell's width, which an
                            // image's width in percent is taken from.
                            .map(|this| match align {
                                ColumnumnAlign::None | ColumnumnAlign::Left => this,
                                ColumnumnAlign::Center if is_flow() => this.text_center(),
                                ColumnumnAlign::Center => this.items_center(),
                                ColumnumnAlign::Right if is_flow() => this.text_right(),
                                ColumnumnAlign::Right => this.items_end(),
                            })
                            .px_3()
                            .py(px(7.))
                            .refine_style(&style.table_cell())
                            .children(content)
                            .into_any_element(),
                    )
                    .into_any_element(),
                );
                if trail > 0. || !is_last_col {
                    cells.push(
                        slack(trail)
                            .when(!is_last_col, |this| this.border_r_1())
                            .into_any_element(),
                    );
                }
            }
            rows.push(
                div()
                    // GPUI keys hover state by element id, so each row needs
                    // its own for its hover highlight to follow the pointer.
                    .id(("row", row_ix))
                    .w_full()
                    .when(row_ix < row_count - 1, |this| this.border_b_1())
                    .border_color(style.border())
                    .flex()
                    .flex_row()
                    // The first row is the header, as everywhere else that
                    // reads a table (`table_data`, `to_markdown`). The
                    // refinement comes last so it can override the defaults.
                    .when(row_ix == 0, |this| {
                        this.bg(style.code_background())
                            .text_color(style.foreground())
                            .when_some(top_left, |this, radius| this.rounded_tl(radius))
                            .when_some(top_right, |this, radius| this.rounded_tr(radius))
                            .refine_style(&style.table_head())
                    })
                    .when(row_ix + 1 == row_count, |this| {
                        this.when_some(bottom_left, |this, radius| this.rounded_bl(radius))
                            .when_some(bottom_right, |this, radius| this.rounded_br(radius))
                    })
                    // Body rows only: the header keeps its own fill.
                    .when_some(
                        style.table_row_hover().filter(|_| row_ix > 0),
                        |this, color| this.hover(|this| this.bg(color)),
                    )
                    .children(cells)
                    .into_any_element(),
            );
        }
        rows
    }

    pub(crate) fn render_block(
        &self,
        options: NodeRenderOptions,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mb = block_gap(&options, &node_cx.render.style);

        match self {
            BlockNode::Root {
                children,
                align,
                indent,
                ..
            } => div()
                .when_some(*align, |this, align| this.text_align(align))
                .when(*indent, |this| {
                    this.pl(body_font_size(node_cx, window) * 1.4)
                })
                .children(children.into_iter().enumerate().map(move |(ix, node)| {
                    // A nested root (an HTML block container) continues the
                    // flow around it: until it shows a block of its own, it
                    // stands where the container stands.
                    let (is_first, prev) = match flow_position(children, ix) {
                        (true, _) => (options.is_first, options.prev),
                        (false, prev) => (false, prev),
                    };
                    node.render_block(
                        NodeRenderOptions {
                            ix,
                            is_first,
                            prev,
                            is_last: options.is_last && ix + 1 == children.len(),
                            ..options
                        },
                        node_cx,
                        window,
                        cx,
                    )
                }))
                .into_any_element(),
            BlockNode::Paragraph(paragraph) => gapped(
                paragraph.render(
                    paragraph.span.map(|span| TextLeafKey::block(span.start)),
                    node_cx,
                    window,
                    cx,
                ),
                mb,
            ),
            BlockNode::Heading {
                level,
                children,
                span,
            } => {
                let (_, line_height, section_gap) = heading_metrics(*level);
                let refinement = node_cx.render.style.heading(*level);
                let text_size = heading_size(*level, node_cx, window);
                // The previous block already leaves a gap below itself, so
                // only the rest of the section gap is added here -- the two
                // collapse like CSS margins. A heading right after another one
                // belongs to the same section and stays close. Nested in a
                // list item, a heading sits flush with the item.
                let top = if options.is_first || options.depth > 0 {
                    px(0.)
                } else {
                    match options.prev {
                        PrevBlock::Heading(_) => text_size * 0.25,
                        PrevBlock::Rule => (text_size * section_gap
                            - rule_space(body_font_size(node_cx, window)))
                        .max(px(0.)),
                        PrevBlock::Other => (text_size * section_gap
                            - node_cx
                                .render
                                .style
                                .paragraph_gap()
                                .to_pixels(window.rem_size()))
                        .max(px(0.)),
                    }
                };
                let bottom = if options.is_last {
                    px(0.)
                } else {
                    text_size * HEADING_BOTTOM_GAP
                };

                div()
                    .pt(top)
                    .pb(bottom)
                    .whitespace_normal()
                    .text_size(text_size)
                    .line_height(relative(line_height))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(*level >= 6, |this| {
                        this.text_color(node_cx.render.style.muted_foreground())
                    })
                    .refine_style(&refinement)
                    .child(children.render(
                        span.map(|span| TextLeafKey::block(span.start)),
                        node_cx,
                        window,
                        cx,
                    ))
                    .into_any_element()
            }
            BlockNode::Blockquote { children, .. } => gapped(
                div()
                    .w_full()
                    .text_color(node_cx.render.style.muted_foreground())
                    .border_l_2()
                    .border_color(node_cx.render.style.border())
                    .pl(body_font_size(node_cx, window) * 0.9)
                    .refine_style(node_cx.render.style.blockquote_style())
                    // Nested tables measure while rendering, before this div applies its text style.
                    .children({
                        let children_len = children.len();
                        children.into_iter().enumerate().map(move |(index, c)| {
                            let is_last = index == children_len - 1;
                            let (is_first, prev) = flow_position(children, index);
                            window.with_text_style(
                                Some(node_cx.render.style.blockquote_style().text.clone()),
                                |window| {
                                    c.render_block(
                                        NodeRenderOptions {
                                            is_first,
                                            prev,
                                            ..options.is_last(is_last)
                                        },
                                        node_cx,
                                        window,
                                        cx,
                                    )
                                },
                            )
                        })
                    })
                    .into_any_element(),
                mb,
            ),
            BlockNode::Surface { name, children, .. } => {
                if children.iter().all(Self::draws_nothing) {
                    // Nothing to hold, as when a stream has only sent the marker.
                    return div().into_any_element();
                }
                // Unless the container sets its own width, it takes the row's,
                // as a blockquote does, so lists and tables in it wrap to the
                // view instead of measuring at their unwrapped width.
                let mut container = node_cx
                    .markdown_extensions
                    .render_block_surface(name, window, cx)
                    .unwrap_or_else(div)
                    .map(|mut this| {
                        let style = this.style();
                        let unset_width = style.size.width.is_none();
                        let unset_min_width = style.min_size.width.is_none();
                        this.when(unset_width, |this| this.w_full())
                            .when(unset_min_width, |this| this.min_w_0())
                    });
                // Nested tables measure while rendering, before the container
                // applies its text style.
                let text_style = container.style().text.clone();
                let blocks = window.with_text_style(Some(text_style), |window| {
                    children
                        .iter()
                        .enumerate()
                        .map(|(ix, child)| {
                            let (is_first, prev) = flow_position(children, ix);
                            child.render_block(
                                NodeRenderOptions {
                                    is_first,
                                    prev,
                                    ..options
                                        .is_last(children[ix + 1..].iter().all(Self::draws_nothing))
                                },
                                node_cx,
                                window,
                                cx,
                            )
                        })
                        .collect::<Vec<_>>()
                });
                gapped(container.children(blocks).into_any_element(), mb)
            }
            BlockNode::List {
                children,
                ordered,
                start,
                ..
            } => div()
                .w_full()
                .min_w_0()
                .pb(mb)
                .children({
                    let mut items = Vec::with_capacity(children.len());
                    let mut item_index = 0;
                    for (ix, item) in children.into_iter().enumerate() {
                        let is_item = item.is_list_item();

                        items.push(Self::render_list_item(
                            item,
                            item_index,
                            NodeRenderOptions {
                                ix,
                                ordered: *ordered,
                                list_start: *start,
                                ..options
                            },
                            node_cx,
                            window,
                            cx,
                        ));

                        if is_item {
                            item_index += 1;
                        }
                    }
                    items
                })
                .into_any_element(),
            BlockNode::CodeBlock(code_block) => code_block.render(&options, node_cx, window, cx),
            BlockNode::Custom { node, state } => {
                let inner = match node_cx.markdown_extensions.render_block(node, window, cx) {
                    Some(rendered) => rendered,
                    None => div().child(node.as_text().to_string()).into_any_element(),
                };

                let mb = if state.is_empty() { rems(0.) } else { mb };
                let mut block = div().pb(mb);
                if let Some(style) = node_cx.render.style.block_style(node.name()) {
                    block = block.refine_style(style);
                }
                let measure_sink = node_cx.measure.clone();
                block
                    .child(CustomBlockElement {
                        content: inner,
                        state: state.clone(),
                        reveal: node_cx.reveal_at(
                            node.span.map(|span| TextLeafKey::block(span.start)),
                            0,
                            1,
                        ),
                        measure_sink,
                    })
                    .into_any_element()
            }
            BlockNode::Table { .. } => {
                // Tables are data and read a step denser than the body. The
                // columns are measured while rendering, so they are measured
                // at the same size the cells are laid out with; the actions
                // row below keeps the body size.
                let text_size = body_font_size(node_cx, window) * (14. / 15.);
                window.with_text_style(
                    Some(TextStyleRefinement {
                        font_size: Some(text_size.into()),
                        ..Default::default()
                    }),
                    |window| {
                        Self::render_table(self, &options, node_cx, text_size, window, cx)
                            .into_any_element()
                    },
                )
            }
            BlockNode::HorizontalRule { .. } => {
                // A section break: a hairline with more room around it than
                // a paragraph gap. The previous block's own gap counts toward
                // the space above, as with headings.
                let space = rule_space(body_font_size(node_cx, window));
                let top = if options.is_first || options.depth > 0 {
                    px(0.)
                } else {
                    let above = match options.prev {
                        PrevBlock::Rule => space,
                        PrevBlock::Heading(level) => {
                            heading_size(level, node_cx, window) * HEADING_BOTTOM_GAP
                        }
                        PrevBlock::Other => node_cx
                            .render
                            .style
                            .paragraph_gap()
                            .to_pixels(window.rem_size()),
                    };
                    (space - above).max(px(0.))
                };
                div()
                    .pt(top)
                    .when(!options.is_last, |this| this.pb(space))
                    .child(div().bg(node_cx.render.style.border()).h(px(1.)))
                    .into_any_element()
            }
            BlockNode::Break { .. } => div().into_any_element(),
            BlockNode::Unknown { .. } | BlockNode::Definition { .. } => div().into_any_element(),
            _ => {
                if cfg!(debug_assertions) {
                    tracing::warn!("unknown implementation: {:?}", self);
                }

                div().into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strong_highlight_follows_the_style() {
        let mut app = gpui::TestApp::new();
        let mut window = app.open_window(|_, _| gpui::Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let strong = gpui::red();
            let link = LinkMark {
                url: "https://example.com".into(),
                ..Default::default()
            };
            let paragraph = Paragraph {
                children: vec![InlineNode::new("ab").marks(vec![
                    (0..1, TextMark::default().bold()),
                    (1..2, TextMark::default().bold().link(link)),
                ])],
                ..Default::default()
            };

            let style = TextViewStyle::default().with_strong(HighlightStyle {
                color: Some(strong),
                ..Default::default()
            });
            let link_color = style.link();
            let styled = NodeContext {
                render: DocumentRenderConfig {
                    style: Arc::new(style),
                    ..Default::default()
                },
                ..Default::default()
            };
            let (_, highlights, _) = paragraph.plain_render(&styled, cx);
            assert_eq!(highlights[0].1.style.color, Some(strong));
            // Bold link keeps the link color.
            assert_eq!(highlights[1].1.style.color, Some(link_color));

            // Unset, strong text keeps the surrounding color.
            let (_, highlights, _) = paragraph.plain_render(&NodeContext::default(), cx);
            assert_eq!(highlights[0].1.style.color, None);
        });
    }

    #[test]
    fn paragraph_highlights_preserve_overlaps_and_utf8_boundaries() {
        let mut app = gpui::TestApp::new();
        let mut window = app.open_window(|_, _| gpui::Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let context = NodeContext::default();
            let link = LinkMark {
                url: "https://example.com".into(),
                ..Default::default()
            };
            let paragraph = Paragraph {
                children: vec![
                    InlineNode::new("a中😀").marks(vec![
                        (0..8, TextMark::default().bold()),
                        (1..8, TextMark::default().italic()),
                        (4..8, TextMark::default().code()),
                    ]),
                    InlineNode::new("文b").marks(vec![
                        (0..4, TextMark::default().link(link.clone())),
                        (0..3, TextMark::default().bold()),
                    ]),
                ],
                ..Default::default()
            };
            let measured = paragraph.inline_highlights(&context, cx);
            let (text, highlights, links) = paragraph.plain_render(&context, cx);
            assert_eq!(text.as_ref(), "a中😀文b");
            assert_eq!(links, vec![(8..12, link)]);
            for spans in [&measured, &highlights] {
                assert_eq!(
                    spans
                        .iter()
                        .map(|(range, _)| range.clone())
                        .collect::<Vec<_>>(),
                    vec![0..1, 1..4, 4..8, 8..11, 11..12]
                );
                for ix in [1, 2] {
                    assert_eq!(spans[ix].1.style.font_weight, Some(FontWeight::BOLD));
                    assert_eq!(spans[ix].1.style.font_style, Some(FontStyle::Italic));
                }
                assert!(spans[2].1.code_style.is_some());
                assert_eq!(spans[2].1.font_size_scale, Some(0.875));
                assert_eq!(spans[3].1.style.font_weight, Some(FontWeight::BOLD));
                assert_eq!(spans[3].1.style.font_style, None);
                assert!(spans[3].1.code_style.is_none());
                assert_eq!(spans[4].1.style.font_weight, None);
            }
            assert!(highlights[3..].iter().all(|(_, highlight)| {
                highlight.style.color == Some(context.render.style.link())
                    && highlight.style.underline.is_some()
            }));
            let items = paragraph.inline_flow_items(None, &[], &[], &context, cx);
            let [
                InlineFlowItem::Text {
                    text: flow_text,
                    highlights: flow_highlights,
                    links: flow_links,
                    ..
                },
            ] = items.as_slice()
            else {
                panic!("one text item");
            };
            assert_eq!(flow_text, &text);
            assert_eq!(**flow_highlights, *highlights);
            assert_eq!(**flow_links, *links);

            // Public callers can supply marks extending into the next node.
            let paragraph = Paragraph {
                children: vec![
                    InlineNode::new("a").marks(vec![(0..2, TextMark::default().bold())]),
                    InlineNode::new("bc").marks(vec![(0..2, TextMark::default().italic())]),
                ],
                ..Default::default()
            };
            let highlights = paragraph.inline_highlights(&context, cx);
            assert_eq!(
                highlights
                    .iter()
                    .map(|(range, _)| range.clone())
                    .collect::<Vec<_>>(),
                vec![0..1, 1..2, 2..3]
            );
            assert_eq!(highlights[1].1.style.font_weight, Some(FontWeight::BOLD));
            assert_eq!(highlights[1].1.style.font_style, Some(FontStyle::Italic));
            assert_eq!(highlights[2].1.style.font_weight, None);
        });
    }

    #[test]
    fn paragraph_highlight_builders_merge_each_mark_once() {
        use super::super::inline::COMBINED_HIGHLIGHT_INPUTS;

        let mut app = gpui::TestApp::new();
        let mut window = app.open_window(|_, _| gpui::Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let context = NodeContext::default();
            let inputs = || COMBINED_HIGHLIGHT_INPUTS.with(|inputs| inputs.get());
            for node_count in [64, 128] {
                let paragraph = Paragraph {
                    children: (0..node_count)
                        .map(|_| {
                            InlineNode::new("a中😀").marks(vec![
                                (0..8, TextMark::default().bold()),
                                (1..8, TextMark::default().italic()),
                                (4..8, TextMark::default().code()),
                            ])
                        })
                        .collect(),
                    ..Default::default()
                };
                let before = inputs();
                paragraph.inline_highlights(&context, cx);
                assert_eq!(inputs() - before, 3 * node_count);
                let before = inputs();
                paragraph.plain_render(&context, cx);
                assert_eq!(inputs() - before, 3 * node_count);
                let before = inputs();
                paragraph.inline_flow_items(None, &[], &[], &context, cx);
                assert_eq!(inputs() - before, 3 * node_count);
            }
        });
    }

    #[test]
    fn host_foregrounds_follow_the_render_context_without_entering_the_paragraph_cache() {
        let mut app = gpui::TestApp::new();
        let mut window = app.open_window(|_, _| gpui::Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let link = LinkMark {
                url: "https://example.com".into(),
                ..Default::default()
            };
            let mut paragraph = Paragraph::default().with_leaf_key(7);
            paragraph.push(InlineNode::new("a中😀link").marks(vec![
                (0..12, TextMark::default().bold()),
                (1..12, TextMark::default().italic().link(link.clone())),
            ]));
            let original = paragraph.clone();
            let base = NodeContext::default();
            let (_, inherited, _) = paragraph.plain_render(&base, cx);
            let cached = paragraph
                .render_cache
                .plain
                .lock()
                .unwrap()
                .clone()
                .unwrap();
            for color in [gpui::red(), gpui::blue()] {
                let context = NodeContext {
                    foregrounds: Some(Arc::new(HashMap::from([(7, vec![(0..12, color)])]))),
                    ..base.clone()
                };
                let (text, highlights, links) = paragraph.plain_render(&context, cx);
                assert_eq!(text.as_ref(), "a中😀link");
                assert_eq!(links, vec![(1..12, link.clone())]);
                assert!(highlights.iter().all(|(_, h)| h.style.color == Some(color)));
                assert!(
                    highlights
                        .iter()
                        .all(|(_, h)| h.style.font_weight == Some(FontWeight::BOLD))
                );
                assert!(
                    highlights
                        .iter()
                        .filter(|(r, _)| r.start >= 1)
                        .all(|(_, h)| h.style.font_style == Some(FontStyle::Italic)
                            && h.style.underline.is_some())
                );
                assert!(Arc::ptr_eq(
                    &cached,
                    paragraph
                        .render_cache
                        .plain
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                ));
            }
            // Clearing a context's ranges restores inherited mark/link colors,
            // even though the document and cached mark styles are unchanged.
            let context = NodeContext {
                foregrounds: Some(Arc::new(HashMap::from([(7, vec![])]))),
                ..base.clone()
            };
            assert_eq!(paragraph.plain_render(&context, cx).1, inherited);
            let invalid = NodeContext {
                foregrounds: Some(Arc::new(HashMap::from([(7, vec![(2..3, gpui::red())])]))),
                ..base.clone()
            };
            assert_eq!(paragraph.plain_render(&invalid, cx).1, inherited);
            let other_leaf = NodeContext {
                foregrounds: Some(Arc::new(HashMap::from([(8, vec![(0..12, gpui::red())])]))),
                ..base
            };
            assert_eq!(paragraph.plain_render(&other_leaf, cx).1, inherited);
            assert_eq!(paragraph, original);
        });
    }

    #[test]
    fn host_foregrounds_override_mixed_links_and_preserve_atom_byte_coordinates() {
        let mut app = gpui::TestApp::new();
        let mut window = app.open_window(|_, _| gpui::Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let link = LinkMark {
                url: "https://example.com".into(),
                ..Default::default()
            };
            let mut paragraph = Paragraph::default().with_leaf_key(7);
            paragraph.push(InlineNode::new("a中😀link").marks(vec![
                (0..12, TextMark::default().bold()),
                (1..12, TextMark::default().link(link.clone())),
                (4..8, TextMark::default().code()),
            ]));
            paragraph.push(
                InlineNode::custom(MarkdownNode::new("atom", ()).text("long fallback"))
                    .marks(vec![(0..13, TextMark::default().link(link.clone()))]),
            );
            paragraph.push(InlineNode::new("尾"));
            paragraph.push(InlineNode::image(ImageNode::default()));
            paragraph.push(InlineNode::new("z"));
            let context = NodeContext {
                foregrounds: Some(Arc::new(HashMap::from([(
                    7,
                    vec![
                        (0..22, gpui::red()),
                        (15..18, gpui::blue()),
                        (21..22, gpui::blue()),
                    ],
                )]))),
                ..Default::default()
            };
            let items = paragraph.inline_flow_items(None, &[], &[], &context, cx);
            assert_eq!(items.len(), 5);
            let InlineFlowItem::Text {
                text,
                highlights,
                links,
                ..
            } = &items[0]
            else {
                panic!("text");
            };
            assert_eq!(text.as_ref(), "a中😀link");
            assert_eq!(**links, [(1..12, link.clone())]);
            assert!(
                highlights
                    .iter()
                    .all(|(_, h)| h.style.color == Some(gpui::red()))
            );
            assert!(
                highlights
                    .iter()
                    .any(|(r, h)| r.start == 4 && h.code_style.is_some())
            );
            let InlineFlowItem::Object {
                style,
                link: actual_link,
                ..
            } = &items[1]
            else {
                panic!("object");
            };
            assert_eq!(style.color, Some(gpui::red()));
            assert_eq!(actual_link.as_ref(), Some(&link));
            assert!(style.underline.is_some());
            for ix in [2, 4] {
                let InlineFlowItem::Text { highlights, .. } = &items[ix] else {
                    panic!("trailing text");
                };
                assert!(
                    highlights
                        .iter()
                        .all(|(_, h)| h.style.color == Some(gpui::blue()))
                );
                assert!(!highlights.is_empty());
            }
        });
    }

    #[test]
    fn block_plugin_selection_copies_both_formats_and_clears_synchronously() {
        let source = "$$\nx\n$$";
        let mut node = MarkdownNode::new("math", ()).text("x").markdown(source);
        node.set_span(Some(Span {
            start: 0,
            end: source.len(),
        }));
        let state = BlockState::default();
        let same_content = BlockNode::Custom {
            node: node.clone(),
            state: BlockState::default(),
        };
        let block = BlockNode::Custom {
            node,
            state: state.clone(),
        };
        let document = crate::text::document::ParsedDocument {
            source: source.into(),
            footnotes: None,
            blocks: Arc::new(vec![block.clone()]),
        };
        assert!(!block.has_selection());
        state.set_selection(Some(BlockSelection::Full));
        // Runtime selection does not affect parsed content equality.
        assert_eq!(block, same_content);
        for blocks in [None, Some(0..=0)] {
            assert_eq!(
                document.selected_text(SelectionFormat::Plain, blocks.clone(), [false; 2]),
                "x\n"
            );
            assert_eq!(
                document.selected_text(SelectionFormat::Source, blocks, [false; 2]),
                source
            );
        }
        assert_eq!(document.selected_source_range(), Some(0..source.len()));

        // A clone shares the retained state, including clearing before repaint.
        block.clear_selection();
        assert!(!document.blocks[0].has_selection());
        assert_eq!(
            document.selected_text(SelectionFormat::Plain, Some(0..=0), [false; 2]),
            ""
        );
        assert_eq!(document.selected_source_range(), None);
    }

    #[test]
    fn block_plugin_empty_endpoint_suppresses_virtualized_copy_fallback() {
        let state = BlockState::default();
        let block = BlockNode::Custom {
            node: MarkdownNode::new("math", ())
                .text("formula")
                .markdown("$$formula$$"),
            state: state.clone(),
        };
        let after = CodeBlock::from_code("after", None::<SharedString>);
        after.set_selection(0..5);
        let document = crate::text::document::ParsedDocument {
            blocks: Arc::new(vec![block, BlockNode::CodeBlock(after)]),
            ..Default::default()
        };
        assert!(
            document
                .selected_text(SelectionFormat::Plain, Some(0..=1), [false; 2])
                .contains("formula")
        );
        state.set_selection(Some(BlockSelection::Empty));
        assert!(document.blocks[0].has_selection());
        for format in [SelectionFormat::Plain, SelectionFormat::Source] {
            let text = document.selected_text(format, Some(0..=1), [false; 2]);
            assert!(text.contains("after"));
            assert!(!text.contains("formula"));
        }
    }

    #[test]
    fn block_plugin_geometry_selects_whole_blocks_in_both_drag_directions() {
        let bounds = Bounds::new(gpui::point(px(10.), px(20.)), gpui::size(px(100.), px(40.)));
        let inside = bounds.center();
        let above = gpui::point(px(0.), px(0.));
        let below = gpui::point(px(0.), px(80.));
        for (start, end) in [(above, inside), (inside, below), (above, below)] {
            assert!(custom_block_is_selected(bounds, start, end));
            assert!(custom_block_is_selected(bounds, end, start));
        }
        assert!(!custom_block_is_selected(bounds, inside, inside));
        // Pointer travel during a click, and any drag that never leaves the
        // block, select nothing.
        for (start, end) in [
            (inside, inside + gpui::point(px(1.), px(0.))),
            (
                bounds.origin,
                bounds.bottom_right() - gpui::point(px(1.), px(1.)),
            ),
        ] {
            assert!(!custom_block_is_selected(bounds, start, end));
            assert!(!custom_block_is_selected(bounds, end, start));
        }
        assert!(!custom_block_is_selected(
            bounds,
            gpui::point(px(150.), px(30.)),
            gpui::point(px(160.), px(40.))
        ));
    }

    #[test]
    fn selected_inline_objects_coalesce_surrounding_emphasis() {
        for (object_mark, expected) in [
            (TextMark::default().italic(), "*fore $x$ aft*"),
            (TextMark::default().italic().bold(), "*fore **$x$** aft*"),
        ] {
            let italic = TextMark::default().italic();
            let before = InlineNode::new("before ").marks(vec![(0..7, italic.clone())]);
            let formula =
                InlineNode::custom(MarkdownNode::new("math", ()).text("x").markdown("$x$"))
                    .marks(vec![(0..1, object_mark)]);
            let after = InlineNode::new(" after").marks(vec![(0..6, italic)]);
            {
                let mut state = formula.state.lock().unwrap();
                state.text = "before ".into();
                state.selection = Some((2..7).into());
            }
            *formula.custom_selection.lock().unwrap() = true;
            let paragraph = Paragraph {
                children: vec![before, formula, after],
                ..Default::default()
            };
            {
                let mut state = paragraph.state.lock().unwrap();
                state.text = " after".into();
                state.selection = Some((0..4).into());
            }
            assert_eq!(paragraph.selected_source(), expected);
        }
    }

    #[test]
    fn consecutive_inline_objects_copy_atomically_without_neighboring_text() {
        let first =
            InlineNode::custom(MarkdownNode::new("math", ()).text("甲²").markdown("$甲^2$"));
        let second = InlineNode::custom(MarkdownNode::new("math", ()).text("b").markdown("$b$"));
        *first.custom_selection.lock().unwrap() = true;
        *second.custom_selection.lock().unwrap() = true;
        let paragraph = Paragraph {
            children: vec![first, second],
            ..Default::default()
        };
        assert_eq!(paragraph.selected_text(), "甲²b");
        assert_eq!(paragraph.selected_source(), "$甲^2$$b$");
        assert!(paragraph.has_selection());
        paragraph.clear_selection();
        assert_eq!(paragraph.selected_text(), "");
        assert_eq!(paragraph.selected_source(), "");
        assert!(!paragraph.has_selection());
    }

    #[test]
    fn selected_inline_object_interleaves_runs_and_preserves_enclosing_mark() {
        let before = InlineNode::new("中文 ");
        let formula =
            InlineNode::custom(MarkdownNode::new("math", ()).text("x²").markdown("$x^2$"))
                .marks(vec![(0..3, TextMark::default().bold())]);
        let after = InlineNode::new(" English");
        {
            let mut preceding = formula.state.lock().unwrap();
            preceding.text = "中文 ".into();
            preceding.selection = Some((3..7).into());
        }
        *formula.custom_selection.lock().unwrap() = true;
        let paragraph = Paragraph {
            children: vec![before, formula, after],
            ..Default::default()
        };
        {
            let mut trailing = paragraph.state.lock().unwrap();
            trailing.text = " English".into();
            trailing.selection = Some((0..4).into());
        }
        assert_eq!(paragraph.selected_text(), "文 x² Eng");
        assert_eq!(paragraph.selected_source(), "文 **$x^2$** Eng");
    }

    #[test]
    fn mark_sets_a_readable_text_color_with_its_background() {
        use gpui::{Empty, TestApp};
        let mut app = TestApp::new();
        let mut window = app.open_window(|_, _| Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let node_cx = NodeContext::default();

            // The default `<mark>` yellow needs dark text, whatever the theme's
            // text color is (light in a dark theme).
            let yellow: Hsla = gpui::rgb(0xfef08a).into();
            let style = mark_highlight(&TextMark::default().highlight(yellow), &node_cx, cx).style;
            assert_eq!(style.background_color, Some(yellow));
            assert_eq!(style.color, Some(gpui::black()));

            // A dark custom highlight gets light text instead.
            let navy: Hsla = gpui::rgb(0x1e3a8a).into();
            let style = mark_highlight(&TextMark::default().highlight(navy), &node_cx, cx).style;
            assert_eq!(style.color, Some(gpui::white()));

            // A translucent mark is composited with the theme surface before
            // choosing the text color. Fully transparent marks keep inherited ink.
            let translucent_black: Hsla = gpui::rgba(0x00000080).into();
            let translucent_white: Hsla = gpui::rgba(0xffffff4d).into();
            assert_eq!(
                mark_text_color(translucent_black, gpui::white()),
                gpui::black()
            );
            assert_eq!(
                mark_text_color(translucent_white, gpui::black()),
                gpui::white()
            );
            let transparent: Hsla = gpui::rgba(0x00000000).into();
            let style =
                mark_highlight(&TextMark::default().highlight(transparent), &node_cx, cx).style;
            assert_eq!(style.color, None);

            // Text that is not marked keeps the inherited color.
            let style = mark_highlight(&TextMark::default().bold(), &node_cx, cx).style;
            assert_eq!(style.color, None);
        });
    }

    #[test]
    fn translucent_mark_cache_tracks_theme_background() {
        use gpui::{Empty, TestApp};
        let mut app = TestApp::new();
        let mut window = app.open_window(|_, _| Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let paragraph = Paragraph {
                children: vec![InlineNode::new("mark").marks(vec![(
                    0..4,
                    TextMark::default().highlight(gpui::rgba(0x00000033).into()),
                )])],
                ..Default::default()
            };
            let context = NodeContext::default();
            crate::Theme::global_mut(cx).tokens.colors.background = gpui::white();
            let (_, light, _) = paragraph.plain_render(&context, cx);
            assert_eq!(light[0].1.style.color, Some(gpui::black()));
            crate::Theme::global_mut(cx).tokens.colors.background = gpui::black();
            let (_, dark, _) = paragraph.plain_render(&context, cx);
            assert_eq!(dark[0].1.style.color, Some(gpui::white()));
        });
    }

    #[test]
    fn link_hook_replaces_or_drops_links_and_the_cache_follows_it() {
        use gpui::{Empty, TestApp};
        let mut app = TestApp::new();
        let mut window = app.open_window(|_, _| Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let link = |url: &str| {
                TextMark::default().link(LinkMark {
                    url: url.to_string().into(),
                    ..Default::default()
                })
            };
            let mut by_reference = TextMark::default();
            by_reference.link = Some(LinkMark {
                identifier: Some("ref".into()),
                ..Default::default()
            });
            // "live dead cited": three links, the last a reference link.
            let paragraph = Paragraph {
                children: vec![InlineNode::new("live dead cited").marks(vec![
                    (0..4, link("https://live.example")),
                    (5..9, link("app://dead")),
                    (10..15, by_reference.clone()),
                ])],
                ..Default::default()
            };
            let mut node_cx = NodeContext::default();
            node_cx.add_ref(
                "ref".into(),
                LinkMark {
                    url: "https://cited.example".into(),
                    ..Default::default()
                },
            );
            let underlined = |highlights: &[(Range<usize>, InlineHighlight)], at: usize| {
                highlights.iter().any(|(range, highlight)| {
                    range.contains(&at) && highlight.style.underline.is_some()
                })
            };

            let (_, highlights, links) = paragraph.plain_render(&node_cx, cx);
            assert_eq!(links.len(), 3, "without a hook every link is drawn");
            assert_eq!(links[2].1.url.as_ref(), "https://cited.example");
            assert!(underlined(&highlights, 5));

            // The hook sees resolved URLs; it drops `app://` and rewrites the
            // reference link.
            let seen = Arc::new(Mutex::new(Vec::<String>::new()));
            let recorded = seen.clone();
            node_cx.link_hook = Some(Arc::new(move |link: &Link, _: &App| {
                recorded.lock().unwrap().push(link.url.to_string());
                if link.url.starts_with("app://") {
                    None
                } else if link.url.contains("cited") {
                    Some(link.clone().url("https://moved.example"))
                } else {
                    Some(link.clone())
                }
            }));
            let (_, highlights, links) = paragraph.plain_render(&node_cx, cx);
            let drawn: Vec<_> = links
                .iter()
                .map(|(range, link)| (range.clone(), link.url.to_string()))
                .collect();
            assert_eq!(
                drawn,
                [
                    (0..4, "https://live.example".to_string()),
                    (10..15, "https://moved.example".to_string()),
                ],
                "the cached render must follow the hook"
            );
            assert!(underlined(&highlights, 0) && underlined(&highlights, 10));
            assert!(!underlined(&highlights, 5), "a dropped link is plain text");
            assert!(
                seen.lock()
                    .unwrap()
                    .contains(&"https://cited.example".to_string())
            );

            // Inline code sends the paragraph through the inline flow, which
            // must apply the hook too; so must a linked custom inline.
            let flow = Paragraph {
                children: vec![
                    InlineNode::new("dead").marks(vec![(0..4, link("app://dead"))]),
                    InlineNode::new("code").marks(vec![(0..4, TextMark::default().code())]),
                    InlineNode::custom(MarkdownNode::new("test", ()).text("x"))
                        .marks(vec![(0..1, link("app://dead"))]),
                    InlineNode::custom(MarkdownNode::new("test", ()).text("y"))
                        .marks(vec![(0..1, by_reference)]),
                ],
                ..Default::default()
            };
            let items = flow.inline_flow_items(None, &[], &[], &node_cx, cx);
            for item in &items {
                if let InlineFlowItem::Text { links, .. } = item {
                    assert!(links.is_empty(), "dropped link survived in the inline flow");
                }
            }
            let objects: Vec<_> = items
                .iter()
                .filter_map(|item| match item {
                    InlineFlowItem::Object { link, .. } => {
                        Some(link.as_ref().map(|l| l.url.to_string()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(objects, [None, Some("https://moved.example".to_string())]);
        });
    }

    /// The text, highlights and links of each text item of an inline flow.
    fn flow_texts(
        items: &[InlineFlowItem],
    ) -> Vec<(
        SharedString,
        Arc<[(Range<usize>, InlineHighlight)]>,
        Arc<[(Range<usize>, LinkMark)]>,
    )> {
        items
            .iter()
            .filter_map(|item| match item {
                InlineFlowItem::Text {
                    text,
                    highlights,
                    links,
                    ..
                } => Some((text.clone(), highlights.clone(), links.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn inline_flow_text_is_kept_between_frames_and_layered_per_frame() {
        use super::super::inline::COMBINED_HIGHLIGHT_INPUTS;

        let mut app = gpui::TestApp::new();
        let mut window = app.open_window(|_, _| gpui::Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let context = NodeContext::default();
            let inputs = || COMBINED_HIGHLIGHT_INPUTS.with(|inputs| inputs.get());
            let cached =
                |paragraph: &Paragraph| paragraph.render_cache.flow.lock().unwrap().clone();
            let mut paragraph = Paragraph::default();
            paragraph
                .push(InlineNode::new("call ").marks(vec![(0..5, TextMark::default().bold())]));
            paragraph
                .push(InlineNode::new("run()").marks(vec![(0..5, TextMark::default().code())]));
            paragraph.push(InlineNode::image(ImageNode::default()));
            paragraph.push(InlineNode::new("after"));

            let first = paragraph.inline_flow_items(None, &[], &[], &context, cx);
            assert_eq!(first.len(), 3);
            let built = cached(&paragraph).expect("the first frame fills the cache");

            // A frame that changes nothing merges no marks and keeps the cache.
            let before = inputs();
            let again = paragraph.inline_flow_items(None, &[], &[], &context, cx);
            assert_eq!(inputs(), before);
            assert!(Arc::ptr_eq(&built, &cached(&paragraph).unwrap()));
            assert_eq!(flow_texts(&again), flow_texts(&first));
            assert!(matches!(again[1], InlineFlowItem::Image { .. }));

            // A fade is layered over the cached text and does not stay in it.
            let faded = paragraph.inline_flow_items(None, &[(0..10, 0.5)], &[], &context, cx);
            let (_, highlights, _) = &flow_texts(&faded)[0];
            assert!(
                highlights
                    .iter()
                    .all(|(_, highlight)| highlight.style.fade_out == Some(0.5))
            );
            assert!(Arc::ptr_eq(&built, &cached(&paragraph).unwrap()));
            let settled = paragraph.inline_flow_items(None, &[], &[], &context, cx);
            assert_eq!(flow_texts(&settled), flow_texts(&first));

            // A clone carries the cache; a change to its children drops it.
            let mut clone = paragraph.clone();
            assert!(Arc::ptr_eq(&built, &cached(&clone).unwrap()));
            clone.push(InlineNode::new(" more"));
            assert!(cached(&clone).is_none());
            let items = clone.inline_flow_items(None, &[], &[], &context, cx);
            assert_eq!(flow_texts(&items)[1].0.as_ref(), "after more");
            assert!(Arc::ptr_eq(&built, &cached(&paragraph).unwrap()));
        });
    }

    /// A frame that layers nothing on a text hands the flow the highlights
    /// and links its paragraph cached, not copies, so the flow's layout key
    /// finds them unchanged by pointer.
    #[test]
    fn inline_flow_items_share_the_cached_highlights_and_links() {
        let mut app = gpui::TestApp::new();
        let mut window = app.open_window(|_, _| gpui::Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let link = TextMark::default().link(LinkMark {
                url: "https://example.com".into(),
                ..Default::default()
            });
            let mut paragraph = Paragraph::default().with_leaf_key(7);
            paragraph.push(InlineNode::new("see ").marks(vec![(0..3, link)]));
            paragraph
                .push(InlineNode::new("run()").marks(vec![(0..5, TextMark::default().code())]));
            let shares_cache = |context: &NodeContext, cx: &mut gpui::App| {
                let items = paragraph.inline_flow_items(None, &[], &[], context, cx);
                let [
                    InlineFlowItem::Text {
                        highlights, links, ..
                    },
                ] = &items[..]
                else {
                    panic!("one text item");
                };
                let flow = paragraph.render_cache.flow.lock().unwrap().clone().unwrap();
                Arc::ptr_eq(highlights, &flow.texts[0].highlights)
                    && Arc::ptr_eq(links, &flow.texts[0].links)
            };

            // Frame after frame, and with a host foreground on another part
            // of the leaf, which does not reach this text.
            let foreground_elsewhere = NodeContext {
                foregrounds: Some(Arc::new(HashMap::from([(7, vec![(20..30, gpui::red())])]))),
                ..Default::default()
            };
            assert!(shares_cache(&NodeContext::default(), cx));
            assert!(shares_cache(&NodeContext::default(), cx));
            assert!(shares_cache(&foreground_elsewhere, cx));
        });
    }

    #[test]
    fn inline_flow_cache_follows_style_theme_and_links() {
        use gpui::{Empty, TestApp};
        let mut app = TestApp::new();
        let mut window = app.open_window(|_, _| Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let link = |url: &str| {
                TextMark::default().link(LinkMark {
                    url: url.to_string().into(),
                    ..Default::default()
                })
            };
            let mut by_reference = TextMark::default();
            by_reference.link = Some(LinkMark {
                identifier: Some("ref".into()),
                ..Default::default()
            });
            // "code live dead cited mark", with inline code to make it a flow.
            let mut paragraph = Paragraph::default();
            paragraph.push(InlineNode::new("code").marks(vec![(0..4, TextMark::default().code())]));
            paragraph.push(InlineNode::new(" live dead cited mark").marks(vec![
                (1..5, link("https://live.example")),
                (6..10, link("app://dead")),
                (11..16, by_reference),
                (
                    17..21,
                    TextMark::default().highlight(gpui::rgba(0x00000033).into()),
                ),
            ]));
            let render = |node_cx: &NodeContext, cx: &mut App| {
                let items = paragraph.inline_flow_items(None, &[], &[], node_cx, cx);
                let [(_, highlights, links)] = flow_texts(&items).try_into().unwrap();
                let urls: Vec<_> = links
                    .iter()
                    .map(|(range, link)| (range.clone(), link.url.to_string()))
                    .collect();
                (highlights, urls)
            };
            let at = |highlights: &[(Range<usize>, InlineHighlight)], ix: usize| {
                highlights
                    .iter()
                    .find(|(range, _)| range.contains(&ix))
                    .map(|(_, highlight)| highlight.style)
                    .unwrap_or_default()
            };

            crate::Theme::global_mut(cx).tokens.colors.background = gpui::white();
            let mut node_cx = NodeContext::default();
            let (highlights, urls) = render(&node_cx, cx);
            assert_eq!(urls[2], (15..20, String::new()), "no definition yet");
            assert_eq!(at(&highlights, 21).color, Some(gpui::black()));

            // A definition arriving later in the document resolves the link.
            node_cx.add_ref(
                "ref".into(),
                LinkMark {
                    url: "https://cited.example".into(),
                    ..Default::default()
                },
            );
            let (_, urls) = render(&node_cx, cx);
            assert_eq!(urls[2], (15..20, "https://cited.example".to_string()));

            // A mark's text color follows the theme background.
            crate::Theme::global_mut(cx).tokens.colors.background = gpui::black();
            let (highlights, _) = render(&node_cx, cx);
            assert_eq!(at(&highlights, 21).color, Some(gpui::white()));

            // Link colors follow the style.
            node_cx.render.style = Arc::new(TextViewStyle::default().with_link(gpui::red()));
            let (highlights, _) = render(&node_cx, cx);
            assert_eq!(at(&highlights, 5).color, Some(gpui::red()));

            // A link hook that drops a link draws it as plain text.
            node_cx.link_hook = Some(Arc::new(|link: &Link, _: &App| {
                (!link.url.starts_with("app://")).then(|| link.clone())
            }));
            let (highlights, urls) = render(&node_cx, cx);
            assert_eq!(
                urls,
                [
                    (5..9, "https://live.example".to_string()),
                    (15..20, "https://cited.example".to_string()),
                ]
            );
            assert!(at(&highlights, 10).underline.is_none());
            assert!(at(&highlights, 5).underline.is_some());
        });
    }

    #[test]
    fn custom_inline_inherits_marks_and_resolves_link_references() {
        use gpui::{Empty, TestApp};
        let mut app = TestApp::new();
        let mut window = app.open_window(|_, _| Empty);
        window.update(|_, _, cx| {
            cx.set_global(crate::Theme::default());
            let mut node_cx = NodeContext::default();
            let mut mark = TextMark::default().bold();
            mark.italic = true;
            mark.strikethrough = true;
            mark.link = Some(LinkMark {
                identifier: Some("ref".into()),
                ..Default::default()
            });
            node_cx.add_ref(
                "ref".into(),
                LinkMark {
                    url: "https://example.com".into(),
                    ..Default::default()
                },
            );
            let paragraph = Paragraph {
                children: vec![
                    InlineNode::custom(MarkdownNode::new("test", ()).text("x"))
                        .marks(vec![(0..1, mark)]),
                ],
                ..Default::default()
            };
            let items = paragraph.inline_flow_items(None, &[], &[], &node_cx, cx);
            let InlineFlowItem::Object { style, link, .. } = &items[0] else {
                panic!()
            };
            assert_eq!(style.font_weight, Some(FontWeight::BOLD));
            assert_eq!(style.font_style, Some(FontStyle::Italic));
            assert!(style.strikethrough.is_some());
            assert_eq!(link.as_ref().unwrap().url.as_ref(), "https://example.com");
        });
    }

    #[test]
    fn table_column_uses_prepared_inline_metrics_after_resource_update() {
        use crate::text::InlineElement;
        use crate::text::inline::test_draw::in_prepaint;
        use gpui::{Image, ImageFormat, TestApp};
        let mut app = TestApp::new();
        let width = Arc::new(std::sync::atomic::AtomicUsize::new(400));
        let render_width = width.clone();
        let mut node_cx = NodeContext::default();
        node_cx.markdown_extensions = Arc::new(MarkdownExtensions::default().plugin(
            crate::text::markdown_ext::TestInlinePlugin::new("test").render_with(
                move |_, _, _, _| {
                    Some(
                        InlineElement::new(
                            gpui::img(Arc::new(Image::from_bytes(
                                ImageFormat::Svg,
                                b"<svg/>".to_vec(),
                            )))
                            .w(px(
                                render_width.load(std::sync::atomic::Ordering::Relaxed) as f32
                            ))
                            .h(px(20.)),
                        )
                        .with_baseline(px(15.)),
                    )
                },
            ),
        ));
        let table = table_of(
            vec![
                vec![plain_cell("ordinary text")],
                vec![TableCell {
                    children: Paragraph {
                        children: vec![InlineNode::custom(MarkdownNode::new("test", ()).text("x"))],
                        ..Default::default()
                    },
                    align: ColumnumnAlign::None,
                }],
            ],
            vec![],
        );
        in_prepaint(&mut app, move |window, cx| {
            let mut cached = None;
            for expected in [400, 600, 10, 400] {
                width.store(expected, std::sync::atomic::Ordering::Relaxed);
                let measured = measure_table_columns(&table, 1, &node_cx, window, cx)[0];
                let current = cached_column_widths(&table);
                assert_eq!(
                    measured,
                    current.widths[0].max(expected as f32 + CELL_PAD_PX)
                );
                assert_eq!(current.custom_cells, vec![(1, 0)]);
                if let Some(cached) = cached.replace(current.clone()) {
                    assert!(Arc::ptr_eq(&cached, &current));
                }
            }
        });
    }

    fn cached_column_widths(table: &Table) -> Arc<TableColumnWidths> {
        table.column_widths_cache.0.lock().unwrap().clone().unwrap()
    }

    #[test]
    fn blockquote_typography_reaches_nested_table_measurement() {
        use crate::text::inline::test_draw::in_prepaint;
        use crate::text::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::TestApp;

        let quote = BlockNode::Blockquote {
            children: vec![BlockNode::Table(table_of(
                vec![vec![plain_cell("0123456789")]],
                vec![],
            ))],
            span: None,
        };
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        in_prepaint(&mut app, move |window, cx| {
            cx.set_global(crate::Theme::default());
            window.with_text_style(
                Some(
                    StyleRefinement::default()
                        .font_family(BODY)
                        .text_size(px(15.))
                        .text,
                ),
                |window| {
                    for (refinement, expected_width) in [
                        (StyleRefinement::default(), 94.),
                        (
                            StyleRefinement::default()
                                .font_family(MONO)
                                .text_size(px(30.))
                                .font_weight(FontWeight::BOLD),
                            199.,
                        ),
                    ] {
                        let node_cx = NodeContext {
                            render: DocumentRenderConfig {
                                style: Arc::new(
                                    TextViewStyle::default().with_blockquote_style(refinement),
                                ),
                                ..Default::default()
                            },
                            body_font_size: px(15.),
                            ..Default::default()
                        };
                        quote.render_block(NodeRenderOptions::default(), &node_cx, window, cx);
                        let BlockNode::Blockquote { children, .. } = &quote else {
                            unreachable!()
                        };
                        let BlockNode::Table(table) = &children[0] else {
                            unreachable!()
                        };
                        // Ten glyphs at the table's 14px size, plus 24px cell padding.
                        assert_eq!(cached_column_widths(table).widths, vec![expected_width]);
                    }
                },
            );
        });
    }

    #[test]
    fn block_surface_typography_reaches_nested_table_measurement() {
        use crate::text::MarkdownExtensions;
        use crate::text::inline::test_draw::in_prepaint;
        use crate::text::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::TestApp;

        let surface = BlockNode::Surface {
            name: "large".into(),
            children: vec![BlockNode::Table(table_of(
                vec![vec![plain_cell("0123456789")]],
                vec![],
            ))],
            span: None,
        };
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        in_prepaint(&mut app, move |window, cx| {
            cx.set_global(crate::Theme::default());
            window.with_text_style(
                Some(
                    StyleRefinement::default()
                        .font_family(BODY)
                        .text_size(px(15.))
                        .text,
                ),
                |window| {
                    let node_cx = NodeContext {
                        body_font_size: px(15.),
                        markdown_extensions: Arc::new(MarkdownExtensions::default().block_surface(
                            "large",
                            |_, _| {
                                div()
                                    .font_family(MONO)
                                    .text_size(px(30.))
                                    .font_weight(FontWeight::BOLD)
                            },
                        )),
                        ..Default::default()
                    };
                    surface.render_block(NodeRenderOptions::default(), &node_cx, window, cx);
                    let BlockNode::Surface { children, .. } = &surface else {
                        unreachable!()
                    };
                    let BlockNode::Table(table) = &children[0] else {
                        unreachable!()
                    };
                    // The same as a blockquote with this text style.
                    assert_eq!(cached_column_widths(table).widths, vec![199.]);
                },
            );
        });
    }

    #[test]
    fn table_columns_cache_preserves_plain_widths_and_clones() {
        use crate::text::inline::test_draw::in_prepaint;
        use crate::text::inline::test_fonts::{BODY, WideMonoTextSystem, record_shaped_lines};
        use gpui::{Refineable as _, TestApp, TextStyle};

        let long = "é界".repeat(2048);
        let table = table_of(
            vec![
                vec![plain_cell(&format!(" \t{long} \nshort\n ")), plain_cell("")],
                vec![plain_cell("short")],
                vec![],
                vec![plain_cell(""), plain_cell("a\nabcdefghijklmnop")],
            ],
            vec![],
        );
        let uncached = table.clone();
        let node_cx = NodeContext::default();
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let (table, node_cx, cached) = in_prepaint(&mut app, move |window, cx| {
            window.set_rem_size(px(20.));
            let style = TextStyle {
                font_family: BODY.into(),
                font_size: rems(1.).into(),
                ..Default::default()
            };
            let cached =
                window.with_text_style(Some(style.subtract(&Default::default())), |window| {
                    let (widths, shaped) = record_shaped_lines(|| {
                        measure_table_columns(&table, 2, &node_cx, window, cx)
                    });
                    assert_eq!(widths, vec![40960. + CELL_PAD_PX + CELL_BORDER_PX, 184.]);
                    assert!(shaped.iter().any(|line| line == &long));
                    assert_eq!(
                        table, uncached,
                        "derived widths do not change table equality"
                    );
                    assert!(uncached.column_widths_cache.0.lock().unwrap().is_none());

                    let cached = cached_column_widths(&table);
                    let cloned = table.clone();
                    for same in [&table, &cloned] {
                        let (again, shaped) = record_shaped_lines(|| {
                            measure_table_columns(same, 2, &node_cx, window, cx)
                        });
                        assert_eq!(again, widths);
                        assert!(shaped.is_empty());
                        assert!(Arc::ptr_eq(&cached, &cached_column_widths(same)));
                    }

                    // A different column count changes which cells draw borders.
                    assert_eq!(
                        measure_table_columns(&cloned, 3, &node_cx, window, cx),
                        vec![widths[0], widths[1] + CELL_BORDER_PX, CELL_MIN_PX]
                    );
                    assert!(!Arc::ptr_eq(&cached, &cached_column_widths(&cloned)));
                    assert!(Arc::ptr_eq(&cached, &cached_column_widths(&table)));
                    assert!(
                        measure_table_columns(&Table::default(), 0, &node_cx, window, cx)
                            .is_empty()
                    );
                    cached
                });
            (table, node_cx, cached)
        });
        // A parsed table can be rendered in another window. Do not reuse a
        // pixel-width cache from a different window's text system.
        in_prepaint(&mut app, move |window, cx| {
            window.set_rem_size(cached.rem_size);
            window.with_text_style(
                Some(cached.text_styles.body.subtract(&Default::default())),
                |window| {
                    measure_table_columns(&table, 2, &node_cx, window, cx);
                    assert!(!Arc::ptr_eq(&cached, &cached_column_widths(&table)));
                },
            );
        });
    }

    #[test]
    fn table_columns_cache_tracks_typography() {
        use crate::text::inline::test_draw::in_prepaint;
        use crate::text::inline::test_fonts::{BODY, MONO, WideMonoTextSystem};
        use gpui::{Refineable as _, TestApp, TextStyle};

        let code = "0123456789";
        let mut paragraph = Paragraph::default();
        paragraph
            .push(InlineNode::new(code).marks(vec![(0..code.len(), TextMark::default().code())]));
        let table = table_of(
            vec![vec![
                plain_cell(code),
                TableCell {
                    children: paragraph,
                    align: ColumnumnAlign::None,
                },
            ]],
            vec![],
        );
        let base = TextStyle {
            font_family: BODY.into(),
            font_size: rems(1.).into(),
            ..Default::default()
        };
        let mut larger = base.clone();
        larger.font_size = rems(2.).into();
        let mut bold = base.clone();
        bold.font_weight = FontWeight::BOLD;
        let mut mono = base.clone();
        mono.font_family = MONO.into();
        let normal_code = HighlightStyle::default();
        let bold_code = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        in_prepaint(&mut app, move |window, cx| {
            let mut previous = None;
            for (style, rem_size, family, inline_code, expected) in [
                (base.clone(), 20., MONO, normal_code, [125., 207.]),
                (base.clone(), 30., MONO, normal_code, [175., 294.5]),
                (larger, 20., MONO, normal_code, [225., 382.]),
                (bold, 20., MONO, normal_code, [175., 250.75]),
                (mono, 20., MONO, normal_code, [225., 207.]),
                (base.clone(), 20., MONO, normal_code, [125., 207.]),
                (base.clone(), 20., BODY, normal_code, [125., 119.5]),
                (base.clone(), 20., MONO, normal_code, [125., 207.]),
                (base, 20., MONO, bold_code, [125., 250.75]),
            ] {
                let mut theme = crate::Theme::default();
                theme.tokens.typography.mono = family.into();
                cx.set_global(theme);
                window.set_rem_size(px(rem_size));
                let node_cx = NodeContext {
                    render: DocumentRenderConfig {
                        style: Arc::new(TextViewStyle::default().with_inline_code(inline_code)),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                window.with_text_style(Some(style.subtract(&Default::default())), |window| {
                    let widths = measure_table_columns(&table, 2, &node_cx, window, cx);
                    for (width, expected) in widths.iter().zip(expected) {
                        assert!((width - expected).abs() < 0.01, "{width} != {expected}");
                    }
                    let cached = cached_column_widths(&table);
                    if let Some(previous) = previous.replace(cached.clone()) {
                        assert!(!Arc::ptr_eq(&previous, &cached));
                    }
                    assert_eq!(
                        measure_table_columns(&table, 2, &node_cx, window, cx),
                        widths
                    );
                    assert!(Arc::ptr_eq(&cached, &cached_column_widths(&table)));
                });
            }
        });
    }

    #[test]
    fn table_columns_cache_is_rebuilt_for_reparsed_tables() {
        use crate::text::format::markdown;
        use crate::text::inline::test_draw::in_prepaint;
        use crate::text::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{Refineable as _, TestApp, TextStyle};

        let mut node_cx = NodeContext::default();
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        in_prepaint(&mut app, move |window, cx| {
            let style = TextStyle {
                font_family: BODY.into(),
                font_size: px(20.).into(),
                ..Default::default()
            };
            window.with_text_style(Some(style.subtract(&Default::default())), |window| {
                let mut previous = None;
                for (text, expected) in [("longer cell", 134.), ("x", CELL_MIN_PX)] {
                    let source = format!("| h |\n| - |\n| {text} |\n");
                    let document = markdown::parse(&source, &mut node_cx).unwrap();
                    let BlockNode::Table(table) = &document.blocks[0] else {
                        panic!("expected a parsed table");
                    };
                    assert!(table.column_widths_cache.0.lock().unwrap().is_none());
                    assert_eq!(
                        measure_table_columns(table, 1, &node_cx, window, cx),
                        vec![expected]
                    );
                    let cached = cached_column_widths(table);
                    if let Some(previous) = previous.replace(cached.clone()) {
                        assert!(!Arc::ptr_eq(&previous, &cached));
                    }
                    assert_eq!(document.source.as_ref(), source);
                }
            });
        });
    }

    /// Table columns are sized from shaped text, so a column of inline code
    /// has to be measured in the code family. Measured in the body font, the
    /// wide-mono test font makes `col_w` come out at half the rendered width.
    #[test]
    fn table_column_of_inline_code_cells_fits_the_mono_width() {
        use crate::text::inline::test_fonts::{MONO, WideMonoTextSystem};
        use gpui::{Empty, TestApp};

        let code = "method_name()";
        let mut paragraph = Paragraph::default();
        paragraph
            .push(InlineNode::new(code).marks(vec![(0..code.len(), TextMark::default().code())]));
        let table = Table {
            children: vec![TableRow {
                children: vec![TableCell {
                    children: paragraph,
                    align: ColumnumnAlign::None,
                }],
            }],
            column_aligns: vec![],
            span: None,
            table_data_cache: TableDataCache::default(),
            column_widths_cache: TableColumnWidthsCache::default(),
        };
        let node_cx = NodeContext::default();

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Empty);
        let (col_w, font_size) = window.update(|_, window, cx| {
            let mut theme = crate::Theme::default();
            theme.tokens.typography.mono = MONO.into();
            cx.set_global(theme);
            let font_size = window.text_style().font_size.to_pixels(window.rem_size());
            (
                measure_table_columns(&table, 1, &node_cx, window, cx),
                font_size,
            )
        });

        let mono_w = f32::from(WideMonoTextSystem::width_of(code, MONO, font_size * 0.875));
        assert!(
            (col_w[0]
                - (mono_w + CELL_PAD_PX + crate::text::inline_flow::INLINE_CODE_PADDING * 2.))
                .abs()
                < 0.01,
            "col_w {} must fit the mono width {} plus padding {}",
            col_w[0],
            mono_w,
            CELL_PAD_PX
        );
    }

    /// A column must fit the images in its cells, as a browser's column fits
    /// its `<img>`: an image adds no text, so its cell is measured again
    /// outside the cache, where its explicit size counts. Measured at a
    /// fixed 100x50 so the test needs no image to load.
    #[test]
    fn table_column_of_an_image_cell_fits_the_image_width() {
        use crate::text::inline::test_draw::in_prepaint;
        use crate::text::inline::test_fonts::{BODY, WideMonoTextSystem};
        use gpui::{Refineable as _, TestApp, TextStyle};

        let mut paragraph = Paragraph::default();
        paragraph.push(InlineNode::image(ImageNode {
            url: "https://example.com/photo.png".into(),
            width: Some(px(100.).into()),
            height: Some(px(50.).into()),
            ..Default::default()
        }));
        let table = Table {
            children: vec![TableRow {
                children: vec![TableCell {
                    children: paragraph,
                    align: ColumnumnAlign::None,
                }],
            }],
            column_aligns: vec![],
            span: None,
            table_data_cache: TableDataCache::default(),
            column_widths_cache: TableColumnWidthsCache::default(),
        };
        let node_cx = NodeContext::default();

        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        in_prepaint(&mut app, move |window, cx| {
            let style = TextStyle {
                font_family: BODY.into(),
                font_size: px(20.).into(),
                ..Default::default()
            };
            window.with_text_style(Some(style.subtract(&Default::default())), |window| {
                assert_eq!(
                    measure_table_columns(&table, 1, &node_cx, window, cx),
                    vec![100. + CELL_PAD_PX]
                );
            });
        });
    }

    #[test]
    fn code_block_highlights_are_cached_by_highlighter_identity() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_highlighter = calls.clone();
        let highlighter: Arc<CodeBlockHighlighterFn> = Arc::new(move |_| {
            calls_for_highlighter.fetch_add(1, Ordering::Relaxed);
            Vec::new()
        });
        let block = CodeBlock::new("fn main() {}".into(), Some("rust".into()), None::<Span>);

        block.highlighted_styles(&highlighter);
        block.highlighted_styles(&highlighter);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let replacement: Arc<CodeBlockHighlighterFn> = Arc::new(|_| Vec::new());
        block.highlighted_styles(&replacement);
        assert!(Arc::ptr_eq(
            &block
                .highlight_cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .highlighter,
            &replacement
        ));
    }

    #[test]
    fn a_new_highlighter_replaces_styles_instead_of_reusing_the_cache() {
        // Swapping the highlighter is how a theme change reaches a code block:
        // the parsed document is untouched, so the styles must come from the
        // new highlighter rather than from the styles cached for the old one.
        let light: Arc<CodeBlockHighlighterFn> = Arc::new(|_| {
            vec![(
                0..2,
                HighlightStyle {
                    color: Some(gpui::rgb(0x0000ff).into()),
                    ..Default::default()
                },
            )]
        });
        let dark: Arc<CodeBlockHighlighterFn> = Arc::new(|_| {
            vec![(
                0..2,
                HighlightStyle {
                    color: Some(gpui::rgb(0xffff00).into()),
                    ..Default::default()
                },
            )]
        });
        let block = CodeBlock::from_code("42", Some("json"));

        let light_styles = block.highlighted_styles(&light);
        let dark_styles = block.highlighted_styles(&dark);

        assert_eq!(light_styles[0].1.color, Some(gpui::rgb(0x0000ff).into()));
        assert_eq!(dark_styles[0].1.color, Some(gpui::rgb(0xffff00).into()));
        assert_eq!(block.code(), "42", "the document must survive the swap");
    }

    #[test]
    fn reconstruct_markdown_wraps_marked_runs() {
        // "bold" fully covered by a bold mark.
        let marks = vec![(0..4, TextMark::default().bold())];
        assert_eq!(reconstruct_markdown("bold", &marks, 0..4), "**bold**");
        // Partial selection inside the bold run still wraps the slice.
        assert_eq!(reconstruct_markdown("bold", &marks, 1..3), "**ol**");
    }

    #[test]
    fn reconstruct_markdown_emits_unmarked_text_verbatim() {
        // "a b c": plain, code, plain across three runs concatenated.
        let text = "a b c";
        let marks = vec![(2..3, TextMark::default().code())];
        assert_eq!(reconstruct_markdown(text, &marks, 0..5), "a `b` c");
        // Selecting only the plain tail.
        assert_eq!(reconstruct_markdown(text, &marks, 3..5), " c");
    }

    #[test]
    fn reconstruct_markdown_handles_code_italic_strike_link() {
        assert_eq!(
            reconstruct_markdown("x", &[(0..1, TextMark::default().code())], 0..1),
            "`x`"
        );
        assert_eq!(
            reconstruct_markdown("x", &[(0..1, TextMark::default().italic())], 0..1),
            "*x*"
        );
        assert_eq!(
            reconstruct_markdown("x", &[(0..1, TextMark::default().strikethrough())], 0..1),
            "~~x~~"
        );
        let link = TextMark::default().link(LinkMark {
            url: "https://example.com".into(),
            ..Default::default()
        });
        assert_eq!(
            reconstruct_markdown("x", &[(0..1, link)], 0..1),
            "[x](https://example.com)"
        );
    }

    #[test]
    fn reconstruct_markdown_leaves_white_space_outside_the_emphasis() {
        let text = "see the whole phrase now";
        let copy =
            |mark: TextMark, selection| reconstruct_markdown(text, &[(4..20, mark)], selection);
        assert_eq!(copy(TextMark::default().bold(), 0..8), "see **the** ");
        assert_eq!(
            copy(TextMark::default().bold(), 7..24),
            " **whole phrase** now"
        );
        assert_eq!(copy(TextMark::default().bold(), 7..8), " ");
        assert_eq!(
            copy(TextMark::default().bold().italic(), 0..14),
            "see ***the whole*** "
        );
        assert_eq!(
            copy(TextMark::default().strikethrough(), 0..8),
            "see ~~the~~ "
        );
        // White space inside a code span is part of the code.
        assert_eq!(
            copy(TextMark::default().bold().code(), 0..8),
            "see **`the `**"
        );
    }

    #[test]
    fn reconstruct_markdown_nested_bold_italic() {
        // A single run marked both bold and italic (as produced by `**_x_**`).
        let mark = TextMark::default().bold().italic();
        // Inner (italic) is applied first, then bold: `***x***`.
        assert_eq!(reconstruct_markdown("x", &[(0..1, mark)], 0..1), "***x***");
    }

    /// Build a paragraph whose combined `state.text` is the concatenation of
    /// its children (mirroring `Paragraph::render`), then set the paragraph
    /// selection so `selected_source` can be exercised without a real paint.
    fn paragraph_with_children(children: Vec<InlineNode>) -> Paragraph {
        let combined: String = children.iter().map(|c| c.text.to_string()).collect();
        let paragraph = Paragraph {
            span: None,
            children,
            state: Arc::new(Mutex::new(InlineState::default())),
            render_cache: ParagraphRenderCache::default(),
        };
        if let Ok(mut state) = paragraph.state.lock() {
            state.set_text(combined.into());
        }
        paragraph
    }

    fn set_paragraph_selection(paragraph: &Paragraph, range: Range<usize>) {
        if let Ok(mut state) = paragraph.state.lock() {
            state.selection = Some(range.into());
        }
    }

    #[test]
    fn paragraph_selected_source_maps_partial_selection_across_runs() {
        // "This has **bold** text." rendered as ["This has ", "bold", " text."].
        let children = vec![
            InlineNode::new("This has ").marks(vec![(0..9, TextMark::default())]),
            InlineNode::new("bold").marks(vec![(0..4, TextMark::default().bold())]),
            InlineNode::new(" text.").marks(vec![(0..6, TextMark::default())]),
        ];
        let paragraph = paragraph_with_children(children);

        // Select the whole paragraph: "This has bold text." -> source with **.
        set_paragraph_selection(&paragraph, 0..(9 + 4 + 6));
        assert_eq!(paragraph.selected_source(), "This has **bold** text.");

        // Select only across the boundary "has **bold** te".
        // Rendered offsets: "has " starts at 5, "bold" at 9..13, " te" 13..16.
        set_paragraph_selection(&paragraph, 5..16);
        assert_eq!(paragraph.selected_source(), "has **bold** te");

        // Select entirely inside the bold run -> still wrapped.
        set_paragraph_selection(&paragraph, 10..12);
        assert_eq!(paragraph.selected_source(), "**ol**");
    }

    #[test]
    fn paragraph_selected_source_matches_text_when_no_marks() {
        let children =
            vec![InlineNode::new("plain words").marks(vec![(0..11, TextMark::default())])];
        let paragraph = paragraph_with_children(children);
        set_paragraph_selection(&paragraph, 0..11);
        assert_eq!(paragraph.selected_source(), "plain words");
        assert_eq!(paragraph.selected_text(), "plain words");
    }

    /// Copy `blocks` the way a view in [`SelectionFormat::SourceAcrossStyles`]
    /// does, with every block painted.
    fn copy_across_styles(blocks: Vec<BlockNode>) -> String {
        let document = crate::text::document::ParsedDocument {
            blocks: blocks.into(),
            ..Default::default()
        };
        document.selected_text(SelectionFormat::SourceAcrossStyles, None, [false; 2])
    }

    #[test]
    fn source_across_styles_copies_plain_text_within_one_style() {
        // "This has **bold** text." rendered as ["This has ", "bold", " text."].
        let paragraph = || {
            paragraph_with_children(vec![
                InlineNode::new("This has ").marks(vec![(0..9, TextMark::default())]),
                InlineNode::new("bold").marks(vec![(0..4, TextMark::default().bold())]),
                InlineNode::new(" text.").marks(vec![(0..6, TextMark::default())]),
            ])
        };
        let copy = |range: Range<usize>| {
            let paragraph = paragraph();
            set_paragraph_selection(&paragraph, range);
            copy_across_styles(vec![BlockNode::Paragraph(paragraph)])
        };

        // Inside the bold run, and up to both of its boundaries.
        assert_eq!(copy(10..12), "ol\n");
        assert_eq!(copy(9..13), "bold\n");
        // Inside the plain text before it, up to the boundary.
        assert_eq!(copy(0..9), "This has \n");
        // Across the boundary, the selection takes in two styles.
        assert_eq!(copy(5..16), "has **bold** te");
        assert_eq!(copy(8..10), " **b**");
    }

    #[test]
    fn source_across_styles_drops_the_url_of_a_link_selected_alone() {
        let link = TextMark::default().link(LinkMark {
            url: "https://example.com".into(),
            ..Default::default()
        });
        let paragraph = paragraph_with_children(vec![
            InlineNode::new("see ").marks(vec![(0..4, TextMark::default())]),
            InlineNode::new("the docs").marks(vec![(0..8, link)]),
        ]);

        set_paragraph_selection(&paragraph, 4..12);
        assert_eq!(
            copy_across_styles(vec![BlockNode::Paragraph(paragraph.clone())]),
            "the docs\n"
        );

        set_paragraph_selection(&paragraph, 0..12);
        assert_eq!(
            copy_across_styles(vec![BlockNode::Paragraph(paragraph)]),
            "see [the docs](https://example.com)"
        );
    }

    #[test]
    fn source_across_styles_drops_the_markup_of_a_single_block() {
        let heading = BlockNode::Heading {
            level: 2,
            children: selected_paragraph("Title"),
            span: None,
        };
        assert_eq!(copy_across_styles(vec![heading]), "Title\n");

        let code = CodeBlock::from_code("let a = 1;\nlet b = 2;", Some("rust"));
        code.set_selection(0..10);
        assert_eq!(
            copy_across_styles(vec![BlockNode::CodeBlock(code)]),
            "let a = 1;\n"
        );

        let item = |text: &str| BlockNode::ListItem {
            children: vec![BlockNode::Paragraph(selected_paragraph(text))],
            spread: false,
            checked: None,
            task_marker: None,
            span: None,
        };
        let unselected_item = BlockNode::ListItem {
            children: vec![BlockNode::Paragraph(paragraph_with_children(vec![
                InlineNode::new("two"),
            ]))],
            spread: false,
            checked: None,
            task_marker: None,
            span: None,
        };
        let list = BlockNode::List {
            ordered: false,
            start: None,
            span: None,
            children: vec![item("one"), unselected_item],
        };
        assert_eq!(copy_across_styles(vec![list]), "one\n");
    }

    #[test]
    fn source_across_styles_keeps_the_source_across_blocks() {
        let item = |text: &str| BlockNode::ListItem {
            children: vec![BlockNode::Paragraph(selected_paragraph(text))],
            spread: false,
            checked: None,
            task_marker: None,
            span: None,
        };
        let list = BlockNode::List {
            ordered: false,
            start: None,
            span: None,
            children: vec![item("one"), item("two")],
        };
        assert_eq!(copy_across_styles(vec![list]), "- one\n- two");

        assert_eq!(
            copy_across_styles(vec![
                BlockNode::Paragraph(selected_paragraph("start")),
                BlockNode::Paragraph(selected_paragraph("end")),
            ]),
            "start\n\nend"
        );
    }

    #[test]
    fn source_across_styles_keeps_the_source_of_an_inline_object() {
        let formula = InlineNode::custom(MarkdownNode::new("math", ()).text("x").markdown("$x$"));
        *formula.custom_selection.lock().unwrap() = true;
        let paragraph = Paragraph {
            children: vec![formula],
            ..Default::default()
        };
        assert_eq!(
            copy_across_styles(vec![BlockNode::Paragraph(paragraph)]),
            "$x$"
        );
    }

    fn selected_paragraph(text: &str) -> Paragraph {
        let len = text.len();
        let paragraph = paragraph_with_children(vec![
            InlineNode::new(text).marks(vec![(0..len, TextMark::default())]),
        ]);
        set_paragraph_selection(&paragraph, 0..len);
        paragraph
    }

    #[test]
    fn heading_selected_source_prefixes_hashes() {
        let heading = BlockNode::Heading {
            level: 2,
            children: selected_paragraph("Title"),
            span: None,
        };
        assert_eq!(heading.selected_text(SelectionFormat::Source), "## Title\n");
        // Rendered text keeps no marker.
        assert_eq!(heading.selected_text(SelectionFormat::Plain), "Title\n");
    }

    #[test]
    fn unordered_list_selected_source_prefixes_dash() {
        let list = BlockNode::List {
            ordered: false,
            start: None,
            span: None,
            children: vec![
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("one"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("two"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
            ],
        };
        assert_eq!(
            list.selected_text(SelectionFormat::Source),
            "- one\n- two\n"
        );
    }

    #[test]
    fn ordered_list_selected_source_preserves_start() {
        let list = BlockNode::List {
            ordered: true,
            start: Some(3),
            span: None,
            children: vec![
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("three"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("four"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
            ],
        };
        assert_eq!(list.to_markdown(), "3. three\n4. four");
        assert_eq!(
            list.selected_text(SelectionFormat::Source),
            "3. three\n4. four\n"
        );
    }

    #[test]
    fn ordered_list_selected_source_preserves_nested_starts_and_continuations() {
        let nested = BlockNode::List {
            ordered: true,
            start: Some(4),
            span: None,
            children: vec![
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("nested"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("again"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
            ],
        };
        let nested_list = BlockNode::List {
            ordered: true,
            start: Some(3),
            span: None,
            children: vec![
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("three")), nested],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("four"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
            ],
        };
        assert_eq!(
            nested_list.selected_text(SelectionFormat::Source),
            "3. three\n   4. nested\n   5. again\n4. four\n"
        );

        let loose_list = BlockNode::List {
            ordered: true,
            start: Some(3),
            span: None,
            children: vec![
                BlockNode::ListItem {
                    children: vec![
                        BlockNode::Paragraph(selected_paragraph("loose")),
                        BlockNode::Paragraph(selected_paragraph("continuation")),
                    ],
                    spread: true,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("four"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
            ],
        };
        assert_eq!(
            loose_list.selected_text(SelectionFormat::Source),
            "3. loose\n\n   continuation\n4. four\n"
        );
    }

    #[test]
    fn nested_list_selected_source_indents_sublists() {
        // - one
        //   - nested
        // - two
        let nested = BlockNode::List {
            ordered: false,
            start: None,
            span: None,
            children: vec![BlockNode::ListItem {
                children: vec![BlockNode::Paragraph(selected_paragraph("nested"))],
                spread: false,
                checked: None,
                task_marker: None,
                span: None,
            }],
        };
        let list = BlockNode::List {
            ordered: false,
            start: None,
            span: None,
            children: vec![
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("one")), nested],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("two"))],
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                },
            ],
        };
        assert_eq!(
            list.selected_text(SelectionFormat::Source),
            "- one\n  - nested\n- two\n"
        );
    }

    /// `document` with all its text selected, copied as Markdown.
    fn copied(document: Result<crate::text::document::ParsedDocument, SharedString>) -> String {
        fn select(block: &BlockNode) {
            let select_all = |text: &Paragraph| set_paragraph_selection(text, 0..text.text().len());
            match block {
                BlockNode::Paragraph(paragraph) => select_all(paragraph),
                BlockNode::Heading { children, .. } => select_all(children),
                BlockNode::CodeBlock(code) => {
                    let len = code.code().len();
                    code.state.lock().unwrap().selection = Some((0..len).into());
                }
                BlockNode::Table(table) => table
                    .children
                    .iter()
                    .flat_map(|row| &row.children)
                    .for_each(|cell| select_all(&cell.children)),
                BlockNode::Root { children, .. }
                | BlockNode::Blockquote { children, .. }
                | BlockNode::List { children, .. }
                | BlockNode::ListItem { children, .. } => children.iter().for_each(select),
                _ => panic!("unexpected block {block:?}"),
            }
        }
        let document = document.unwrap();
        document.blocks.iter().for_each(select);
        document.blocks[0].selected_text(SelectionFormat::Source)
    }

    #[test]
    fn list_selected_source_keeps_the_paragraphs_of_an_item_apart() {
        use crate::text::format::markdown::parse;

        for source in [
            "1. Open the file.\n\n   It may take a moment.\n2. Save it.\n",
            "- Run:\n\n  ```sh\n  make\n  ```\n\n  Then wait.\n",
            // A tight item stays tight.
            "- Run:\n  ```sh\n  make\n  ```\n  Then wait.\n",
            "- # Title\n  Text\n  > Quote\n",
        ] {
            assert_eq!(copied(parse(source, &mut NodeContext::default())), source);
        }
        // Blank lines below a nested list hold no indentation either.
        assert_eq!(
            copied(parse(
                "- a\n\n  - c\n\n  e\n\n  ```\n  x\n\n  y\n  ```\n",
                &mut NodeContext::default()
            )),
            "- a\n  - c\n\n  e\n\n  ```\n  x\n\n  y\n  ```\n"
        );
    }

    #[test]
    fn list_selected_source_keeps_html_text_apart_from_the_block_above_it() {
        for (item, markdown) in [
            ("a<p>b</p>", "- a\n\n  b\n"),
            ("a<blockquote>q</blockquote>b", "- a\n  > q\n\n  b\n"),
            (
                "<table><tr><td>x</td><td>y</td></tr></table>b",
                "- | x | y |\n  | :-- | :-- |\n\n  b\n",
            ),
            // These end by themselves.
            ("<h2>t</h2>b", "- ## t\n  b\n"),
            ("<pre>x</pre>b", "- ```\n  x\n  ```\n  b\n"),
        ] {
            let html = format!("<ul><li>{item}</li></ul>");
            assert_eq!(
                copied(crate::text::format::html::parse(
                    &html,
                    &mut NodeContext::default()
                )),
                markdown,
                "{html}"
            );
        }
    }

    #[test]
    fn list_selected_source_keeps_text_below_a_nested_list() {
        let list = |start: Option<u32>, items: Vec<Vec<BlockNode>>| BlockNode::List {
            ordered: start.is_some(),
            start,
            span: None,
            children: items
                .into_iter()
                .map(|children| BlockNode::ListItem {
                    children,
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                })
                .collect(),
        };
        let paragraph = |text: &str| BlockNode::Paragraph(selected_paragraph(text));
        let steps = list(
            Some(1),
            vec![
                vec![
                    paragraph("Install"),
                    list(
                        None,
                        vec![vec![paragraph("macOS")], vec![paragraph("Linux")]],
                    ),
                    paragraph("Then restart."),
                    list(Some(3), vec![vec![paragraph("Log in")]]),
                ],
                vec![paragraph("Done")],
            ],
        );
        assert_eq!(
            steps.selected_text(SelectionFormat::Source),
            "1. Install\n   - macOS\n   - Linux\n\n   Then restart.\n\n   3. Log in\n2. Done\n"
        );
    }

    #[test]
    fn task_list_selected_source_restores_checkboxes() {
        let list = BlockNode::List {
            ordered: false,
            start: None,
            span: None,
            children: vec![
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("done"))],
                    spread: false,
                    checked: Some(true),
                    task_marker: None,
                    span: None,
                },
                BlockNode::ListItem {
                    children: vec![BlockNode::Paragraph(selected_paragraph("todo"))],
                    spread: false,
                    checked: Some(false),
                    task_marker: None,
                    span: None,
                },
            ],
        };
        assert_eq!(
            list.selected_text(SelectionFormat::Source),
            "- [x] done\n- [ ] todo\n"
        );
    }

    #[test]
    fn blockquote_selected_source_prefixes_gt() {
        let quote = BlockNode::Blockquote {
            span: None,
            children: vec![BlockNode::Paragraph(selected_paragraph("quoted text"))],
        };
        assert_eq!(
            quote.selected_text(SelectionFormat::Source),
            "> quoted text\n"
        );
    }

    #[test]
    fn blockquote_selected_source_keeps_paragraphs_apart() {
        let quote = BlockNode::Blockquote {
            span: None,
            children: vec![
                BlockNode::Paragraph(selected_paragraph("first paragraph")),
                BlockNode::Paragraph(selected_paragraph("second paragraph")),
            ],
        };
        assert_eq!(
            quote.selected_text(SelectionFormat::Source),
            "> first paragraph\n>\n> second paragraph\n"
        );
    }

    #[test]
    fn html_selected_source_keeps_text_apart_from_the_block_after_it() {
        fn select(block: &BlockNode) {
            match block {
                BlockNode::Root { children, .. } => children.iter().for_each(select),
                BlockNode::Paragraph(paragraph) => {
                    set_paragraph_selection(paragraph, 0..paragraph.text().len());
                }
                _ => panic!("unexpected block {block:?}"),
            }
        }
        for (html, markdown) in [
            (
                "<div>To:<div>Ann</div></div><div>From:<div>Bob</div></div>",
                "To:\n\nAnn\n\nFrom:\n\nBob",
            ),
            ("<p>one</p><p>two</p>three", "one\n\ntwo\n\nthree"),
        ] {
            let document =
                crate::text::format::html::parse(html, &mut NodeContext::default()).unwrap();
            document.blocks.iter().for_each(select);
            assert_eq!(
                document.selected_text(SelectionFormat::Source, None, [false; 2]),
                markdown,
                "{html}"
            );
        }
    }

    #[test]
    fn table_selected_source_pipes_cells_with_alignment_row() {
        let cell = |text: &str| TableCell {
            children: selected_paragraph(text),
            align: ColumnumnAlign::None,
        };
        let table = Table {
            children: vec![
                TableRow {
                    children: vec![cell("Name"), cell("Age")],
                },
                TableRow {
                    children: vec![cell("Alice"), cell("30")],
                },
            ],
            column_aligns: vec![ColumnumnAlign::Left, ColumnumnAlign::Right],
            span: None,
            table_data_cache: TableDataCache::default(),
            column_widths_cache: TableColumnWidthsCache::default(),
        };
        let block = BlockNode::Table(table);
        assert_eq!(
            block.selected_text(SelectionFormat::Source),
            "| Name | Age |\n| :-- | --: |\n| Alice | 30 |\n"
        );
    }

    #[test]
    fn a_copied_table_keeps_a_pipe_inside_its_cell() {
        let cell = |text: &str| TableCell {
            children: selected_paragraph(text),
            align: ColumnumnAlign::None,
        };
        let block = BlockNode::Table(table_of(
            vec![
                vec![cell("Type"), cell("Means")],
                vec![cell("A | B"), cell("either")],
            ],
            vec![ColumnumnAlign::Left, ColumnumnAlign::Left],
        ));
        assert_eq!(
            block.selected_text(SelectionFormat::Source),
            "| Type | Means |\n| :-- | :-- |\n| A \\| B | either |\n"
        );
    }

    /// A drag that starts in a table cell stays in it, so the copy is the
    /// cell's text alone: no pipes, no delimiter row, no other cells or rows.
    #[test]
    fn a_selection_in_one_table_cell_copies_only_that_cell() {
        let table = table_of(
            vec![
                vec![plain_cell("Name"), plain_cell("Age")],
                vec![
                    TableCell {
                        children: selected_paragraph("Alice"),
                        align: ColumnumnAlign::None,
                    },
                    plain_cell("30"),
                ],
            ],
            vec![ColumnumnAlign::Left, ColumnumnAlign::Right],
        );
        let block = BlockNode::Table(table);
        assert_eq!(block.selected_text(SelectionFormat::Plain).trim(), "Alice");
        assert_eq!(block.selected_text(SelectionFormat::Source), "Alice\n");
    }

    /// A cell holding plain text, as `Table::to_markdown` and
    /// `Table::table_data` see it (neither needs a selection).
    fn plain_cell(text: &str) -> TableCell {
        TableCell {
            children: Paragraph::new(text.to_string()),
            align: ColumnumnAlign::None,
        }
    }

    fn table_of(rows: Vec<Vec<TableCell>>, column_aligns: Vec<ColumnumnAlign>) -> Table {
        Table {
            children: rows
                .into_iter()
                .map(|children| TableRow { children })
                .collect(),
            column_aligns,
            span: None,
            table_data_cache: TableDataCache::default(),
            column_widths_cache: TableColumnWidthsCache::default(),
        }
    }

    #[test]
    fn table_to_markdown_pipes_cells_with_alignment_row() {
        let table = table_of(
            vec![
                vec![plain_cell("Name"), plain_cell("Age"), plain_cell("Score")],
                vec![plain_cell("Alice"), plain_cell("30"), plain_cell("9.5")],
            ],
            vec![
                ColumnumnAlign::Left,
                ColumnumnAlign::Center,
                ColumnumnAlign::Right,
            ],
        );

        assert_eq!(
            table.to_markdown(),
            "| Name | Age | Score |\n| :-- | :-: | --: |\n| Alice | 30 | 9.5 |"
        );
        // The block arm delegates to it.
        assert_eq!(
            BlockNode::Table(table.clone()).to_markdown(),
            table.to_markdown()
        );
    }

    #[test]
    fn table_to_markdown_keeps_outer_pipes_for_a_single_column() {
        let table = table_of(
            vec![vec![plain_cell("Symbol")], vec![plain_cell("TSLA.US")]],
            vec![ColumnumnAlign::Left],
        );

        assert_eq!(table.to_markdown(), "| Symbol |\n| :-- |\n| TSLA.US |");
    }

    #[test]
    fn table_to_markdown_escapes_pipes_and_keeps_inline_marks() {
        let bold = TableCell {
            children: paragraph_with_children(vec![
                InlineNode::new("bold").marks(vec![(0..4, TextMark::default().bold())]),
            ]),
            align: ColumnumnAlign::None,
        };
        let table = table_of(
            vec![
                vec![plain_cell("a | b"), plain_cell("plain")],
                vec![plain_cell("c"), bold],
            ],
            vec![ColumnumnAlign::Left, ColumnumnAlign::Left],
        );

        assert_eq!(
            table.to_markdown(),
            "| a \\| b | plain |\n| :-- | :-- |\n| c | **bold** |"
        );
    }

    #[test]
    fn table_to_markdown_keeps_every_style_of_a_cell() {
        for cell in [
            "[**bold link**](https://example.com)",
            "***bold italic***",
            "~~**gone**~~",
            "see **bold with `code`** and *more*",
            "[link](https://example.com \"Title\")",
        ] {
            let source = format!("| {cell} | b |\n| :-- | :-- |\n| c | d |");
            let document =
                crate::text::format::markdown::parse(&source, &mut NodeContext::default()).unwrap();
            assert_eq!(document.to_markdown(), source);
        }
    }

    #[test]
    fn table_data_snapshots_plain_cells_and_markdown() {
        let mut table = table_of(
            vec![
                vec![plain_cell("  Name  "), plain_cell("Age")],
                vec![plain_cell("Alice"), plain_cell("30")],
            ],
            vec![ColumnumnAlign::Left, ColumnumnAlign::Right],
        );
        table.span = Some(Span { start: 4, end: 42 });

        let data = table.table_data();
        assert_eq!(data.headers, vec!["Name", "Age"]);
        assert_eq!(data.rows, vec![vec!["Alice", "30"]]);
        assert_eq!(data.markdown, table.to_markdown());
        assert_eq!(data.span, Some(4..42));
    }

    #[test]
    fn cloned_table_keeps_cached_table_data() {
        // Streaming appends deep-clone every block; the clone must reuse the
        // cached snapshot instead of rebuilding it.
        let table = table_of(
            vec![vec![plain_cell("Name")], vec![plain_cell("Alice")]],
            vec![ColumnumnAlign::Left],
        );
        let data = table.cached_table_data();

        #[expect(
            clippy::redundant_clone,
            reason = "This test verifies that cloning a table shares its cached snapshot"
        )]
        let cloned = table.clone();
        assert!(Arc::ptr_eq(&data, &cloned.cached_table_data()));
    }

    #[test]
    fn table_data_handles_tables_without_rows() {
        // Header only: still a valid table, with no data rows.
        let header_only = table_of(
            vec![vec![plain_cell("Name"), plain_cell("Age")]],
            vec![ColumnumnAlign::Left, ColumnumnAlign::Left],
        );
        let data = header_only.table_data();
        assert_eq!(data.headers, vec!["Name", "Age"]);
        assert!(data.rows.is_empty());
        assert_eq!(data.markdown, "| Name | Age |\n| :-- | :-- |");

        // No rows at all (a table still streaming in): an empty snapshot.
        assert_eq!(Table::default().table_data(), TableData::default());
    }

    #[test]
    fn test_image_node_source() {
        use gpui::{ImageFormat, ImageSource, Resource};

        fn image_node(url: &str) -> ImageNode {
            ImageNode {
                url: url.into(),
                ..Default::default()
            }
        }

        // Document-provided values stay URI-backed, including `file://` and
        // scheme-less strings, so the document never gets implicit
        // filesystem access through `Resource::Embedded`.
        fn assert_uri(url: &str) {
            match image_node(url).source() {
                ImageSource::Resource(Resource::Uri(uri)) => assert_eq!(uri.as_ref(), url),
                _ => panic!("expected Uri for {url:?}"),
            }
        }
        assert_uri("https://example.com/logo.png");
        assert_uri("http://example.com/logo.png");
        assert_uri("website/public/logo.svg");
        assert_uri("./images/a.png");
        assert_uri("../images/a.png");
        assert_uri("/absolute/path/logo.svg");
        assert_uri("file:///absolute/path/logo.svg");
        assert_uri(r"C:\images\logo.png");
        assert_uri("docs/a:b.png");
        assert_uri("data:text/plain;base64,aGVsbG8=");

        // A `data:` image is decoded once and the same decoded image is
        // handed to every render.
        let node = image_node("data:image/png;base64,iVBORw0KGgo=");
        let ImageSource::Image(first) = node.source() else {
            panic!("expected an embedded image");
        };
        assert_eq!(first.format(), ImageFormat::Png);
        assert_eq!(first.bytes(), b"\x89PNG\r\n\x1a\n");
        let ImageSource::Image(second) = node.source() else {
            panic!("expected an embedded image");
        };
        assert!(Arc::ptr_eq(&first, &second));
    }

    /// Images with nothing between them share a line, as a browser draws
    /// `<img>` inline; the plain image path stacked them one per row.
    #[test]
    fn a_paragraph_of_several_images_is_an_inline_flow() {
        use crate::text::format::markdown;

        let mut node_cx = NodeContext::default();
        for (source, expected) in [
            ("![a](a.png)", true),
            ("![a](a.png)![b](b.png)", true),
            (
                "[![a](a.png)](https://a.com)[![b](b.png)](https://b.com)",
                true,
            ),
            ("![a](a.png) ![b](b.png)", true),
        ] {
            let document = markdown::parse(source, &mut node_cx).unwrap();
            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected a paragraph for {source}");
            };
            assert_eq!(paragraph.should_render_inline_flow(), expected, "{source}");
        }
    }

    /// Superscript and subscript change size and baseline, which a plain
    /// `Inline` cannot paint, so a script mark takes the inline flow.
    #[test]
    fn a_paragraph_with_a_superscript_is_an_inline_flow() {
        use crate::text::format::markdown;

        let mut node_cx = NodeContext::default();
        for (source, expected) in [
            ("plain body", false),
            ("mc<sup>2</sup>", true),
            ("H<sub>2</sub>O", true),
        ] {
            let document = markdown::parse(source, &mut node_cx).unwrap();
            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected a paragraph for {source}");
            };
            assert_eq!(paragraph.should_render_inline_flow(), expected, "{source}");
        }
    }

    fn image_paragraph(alt: &str, url: &str) -> Paragraph {
        let image = ImageNode {
            url: url.into(),
            alt: Some(alt.into()),
            ..Default::default()
        };
        Paragraph {
            span: None,
            children: vec![InlineNode::image(image)],
            state: Arc::new(Mutex::new(InlineState::default())),
            render_cache: ParagraphRenderCache::default(),
        }
    }

    /// A paragraph that is only an image takes the flow, like any image
    /// (#4787); when the image fails to load it still shows the broken image
    /// icon and alt text in the paragraph's typography, instead of nothing.
    #[test]
    fn image_only_paragraph_that_fails_to_load_shows_its_alt_text() {
        use super::super::inline::test_fonts::{BODY, WideMonoTextSystem};
        use super::super::inline_flow::broken_image_size;
        use gpui::{
            AbsoluteLength, AvailableSpace, Context, Render, Size, TestApp, TextStyle, canvas, size,
        };
        use std::{cell::Cell, rc::Rc};

        struct Probe {
            measured: Rc<Cell<Option<(Size<Pixels>, Size<Pixels>)>>>,
        }

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let measured = self.measured.clone();
                canvas(
                    move |_, window, cx| {
                        let style = TextStyle {
                            font_family: BODY.into(),
                            font_size: AbsoluteLength::Pixels(px(10.)),
                            line_height: px(20.).into(),
                            ..Default::default()
                        };
                        let mut node_cx = NodeContext::default();
                        node_cx.render.image_source = Some(Arc::new(|_: &gpui::SharedUri| {
                            ImageSource::from(|_: &mut Window, _: &mut App| {
                                Some(Err(gpui::ImageCacheError::Asset("not found".into())))
                            })
                        }));
                        let paragraph = image_paragraph("The build graph", "missing.png");
                        assert!(paragraph.should_render_inline_flow());
                        window.with_text_style(
                            Some(style.subtract(&Default::default())),
                            |window| {
                                let mut element = paragraph.render(None, &node_cx, window, cx);
                                let laid_out = element.layout_as_root(
                                    size(
                                        AvailableSpace::Definite(px(300.)),
                                        AvailableSpace::MinContent,
                                    ),
                                    window,
                                    cx,
                                );
                                let expected = broken_image_size(
                                    "The build graph",
                                    &window.text_style(),
                                    window.line_height(),
                                    window.rem_size(),
                                    window,
                                );
                                measured.set(Some((laid_out, expected)));
                            },
                        );
                    },
                    |_, _, _, _| {},
                )
                .size_full()
            }
        }

        let measured = Rc::new(Cell::new(None));
        let mut app = TestApp::with_text_system(Arc::new(WideMonoTextSystem));
        let mut window = app.open_window(|_, _| Probe {
            measured: measured.clone(),
        });
        window.draw();

        let (laid_out, expected) = measured.get().expect("measured in prepaint");
        let alt_width = WideMonoTextSystem::width_of("The build graph", BODY, px(10.));
        assert!(
            expected.width > alt_width,
            "{expected:?} has room for the icon and the alt text"
        );
        // The placeholder stands on the line's baseline, as a broken `<img>`
        // does in a browser, so the line's room below it adds to its height.
        assert!(
            laid_out.height > expected.height,
            "{laid_out:?} holds the broken image {expected:?} on a line"
        );
        assert!(
            laid_out.width >= expected.width,
            "{laid_out:?} holds the broken image {expected:?}"
        );
    }

    #[test]
    fn reconstruct_markdown_emits_sup_and_sub_tags() {
        assert_eq!(
            reconstruct_markdown("2", &[(0..1, TextMark::default().superscript())], 0..1),
            "<sup>2</sup>"
        );
        assert_eq!(
            reconstruct_markdown("2", &[(0..1, TextMark::default().subscript())], 0..1),
            "<sub>2</sub>"
        );
    }

    #[test]
    fn paragraph_to_markdown_emits_superscript_link() {
        let link = LinkMark {
            url: "https://x.test/2".into(),
            ..Default::default()
        };
        let children = vec![
            InlineNode::new("2").marks(vec![(0..1, TextMark::default().superscript().link(link))]),
        ];
        let paragraph = paragraph_with_children(children);
        assert_eq!(
            paragraph.to_markdown().trim_end(),
            "[<sup>2</sup>](https://x.test/2)"
        );
    }

    #[test]
    fn paragraph_to_markdown_emits_sup_and_sub_tags() {
        let children = vec![
            InlineNode::new("mc").marks(vec![(0..2, TextMark::default())]),
            InlineNode::new("2").marks(vec![(0..1, TextMark::default().superscript())]),
            InlineNode::new(" H").marks(vec![(0..2, TextMark::default())]),
            InlineNode::new("2").marks(vec![(0..1, TextMark::default().subscript())]),
            InlineNode::new("O").marks(vec![(0..1, TextMark::default())]),
        ];
        let paragraph = paragraph_with_children(children);
        assert_eq!(paragraph.to_markdown(), "mc<sup>2</sup> H<sub>2</sub>O\n\n");
    }

    #[test]
    fn paragraph_to_markdown_keeps_link_addresses_and_titles_whole() {
        for source in [
            "Open [the report](<my report.pdf>) now",
            "Open [the report](<report(1.pdf>) now",
            "Open [the report](<report)1(.pdf> \"Draft\") now",
            "Open [the report](report_(1).pdf) now",
            "Open [the report](report.pdf \"The \\\"final\\\" one\") now",
            "Open [the report](<> \"Draft\") now",
            "Look ![at this](<my shot.png> \"A \\\"shot\\\"\") now",
            r#"Open [the report](<C:\\My Docs\\_a\\> "a\\\"b") now"#,
        ] {
            let document =
                crate::text::format::markdown::parse(source, &mut NodeContext::default()).unwrap();
            assert_eq!(document.blocks[0].to_markdown(), source);
        }
        assert_eq!(link_target("a\nb", None), "<a%0Ab>");
    }

    /// Every mark round-trips, including the two Markdown has no plain syntax
    /// for.
    #[test]
    fn marks_round_trip_through_reconstruction() {
        let wrap = |mark: TextMark| reconstruct_markdown("x", &[(0..1, mark)], 0..1);

        assert_eq!(wrap(TextMark::default().bold()), "**x**");
        assert_eq!(wrap(TextMark::default().italic()), "*x*");
        assert_eq!(wrap(TextMark::default().code()), "`x`");
        assert_eq!(wrap(TextMark::default().strikethrough()), "~~x~~");
        assert_eq!(
            wrap(TextMark::default().highlight(gpui::rgb(0xfef08a).into())),
            "==x=="
        );
        // No Markdown syntax for underline, so it keeps the tag it came from.
        assert_eq!(wrap(TextMark::default().underline()), "<u>x</u>");
        assert_eq!(wrap(TextMark::default().superscript()), "<sup>x</sup>");
        assert_eq!(wrap(TextMark::default().subscript()), "<sub>x</sub>");

        // A link keeps its title, which Markdown carries after the URL.
        assert_eq!(
            wrap(TextMark::default().link(LinkMark {
                url: "https://example.com".into(),
                title: Some("Tip".into()),
                ..Default::default()
            })),
            "[x](https://example.com \"Tip\")"
        );
    }

    /// A parent mark covers its children's, so the marks of one run overlap.
    /// Copying such a run writes each byte once, with every mark on it.
    #[test]
    fn paragraph_selected_source_keeps_overlapping_marks() {
        let children = vec![InlineNode::new("abcd").marks(vec![
            (0..2, TextMark::default().underline()),
            (0..4, TextMark::default().strikethrough()),
        ])];
        let paragraph = paragraph_with_children(children);
        set_paragraph_selection(&paragraph, 0..4);
        assert_eq!(paragraph.selected_source(), "~~<u>ab</u>cd~~");

        let children = vec![InlineNode::new("bold code").marks(vec![
            (5..9, TextMark::default().code()),
            (0..9, TextMark::default().bold()),
        ])];
        let paragraph = paragraph_with_children(children);
        set_paragraph_selection(&paragraph, 0..9);
        assert_eq!(paragraph.selected_source(), "**bold `code`**");
    }

    /// A block the selection covers whole comes straight from the source, so it
    /// keeps what the author wrote instead of a normalized reconstruction.
    #[test]
    fn document_selected_source_slices_covered_blocks_from_the_source() {
        use crate::text::document::ParsedDocument;

        // `_italic_`, the `3.` start and the column padding all survive only
        // because the block is copied, not rebuilt.
        let source = "start\n\n3. _one_\n4. two\n\n---\n\nend";
        let list = "3. _one_\n4. two";
        let list_start = source.find(list).unwrap();
        let rule_start = source.find("---").unwrap();

        let document = ParsedDocument {
            source: source.into(),
            footnotes: None,
            blocks: vec![
                BlockNode::Paragraph(selected_paragraph("start")),
                BlockNode::List {
                    ordered: true,
                    start: Some(3),
                    children: vec![],
                    span: Some(Span {
                        start: list_start,
                        end: list_start + list.len(),
                    }),
                },
                BlockNode::HorizontalRule {
                    span: Some(Span {
                        start: rule_start,
                        end: rule_start + 3,
                    }),
                },
                BlockNode::Paragraph(selected_paragraph("end")),
            ]
            .into(),
        };

        assert_eq!(
            document.selected_text(SelectionFormat::Source, None, [false; 2]),
            "start\n\n3. _one_\n4. two\n\n---\n\nend"
        );
    }

    #[test]
    fn document_selected_source_includes_enclosed_image() {
        use crate::text::document::ParsedDocument;

        // A standalone image between two selected paragraphs is covered by the
        // selection, so it is copied whole even though it holds no selection of
        // its own — straight out of the source the parser located it in.
        let source = "before\n\n![alt](https://example.com/i.png)\n\nafter";
        let image_markdown = "![alt](https://example.com/i.png)";
        let start = source.find(image_markdown).unwrap();
        let mut image = image_paragraph("alt", "https://example.com/i.png");
        image.span = Some(Span {
            start,
            end: start + image_markdown.len(),
        });

        let document = ParsedDocument {
            source: source.into(),
            footnotes: None,
            blocks: vec![
                BlockNode::Paragraph(selected_paragraph("before")),
                BlockNode::Paragraph(image),
                BlockNode::Paragraph(selected_paragraph("after")),
            ]
            .into(),
        };
        assert_eq!(
            document.selected_text(SelectionFormat::Source, None, [false; 2]),
            "before\n\n![alt](https://example.com/i.png)\n\nafter"
        );
    }

    #[test]
    fn document_selected_source_drops_unenclosed_image() {
        use crate::text::document::ParsedDocument;

        // An image after the only selected block, with nothing selected after
        // it, is not enclosed and is dropped.
        let document = ParsedDocument {
            source: String::new().into(),
            footnotes: None,
            blocks: vec![
                BlockNode::Paragraph(selected_paragraph("before")),
                BlockNode::Paragraph(image_paragraph("alt", "u")),
            ]
            .into(),
        };
        assert_eq!(
            document.selected_text(SelectionFormat::Source, None, [false; 2]),
            "before"
        );
    }

    fn selected_code_block(code: &str, lang: Option<&str>) -> BlockNode {
        let block = CodeBlock::new(
            code.to_string().into(),
            lang.map(|l| l.to_string().into()),
            None::<Span>,
        );
        if let Ok(mut state) = block.state.lock() {
            let len = state.text.len();
            state.selection = Some((0..len).into());
        }
        BlockNode::CodeBlock(block)
    }

    #[test]
    fn code_block_selected_source_wraps_in_fence_with_lang() {
        let block = selected_code_block("let x = 1;\n", Some("rust"));
        let code = block.selected_text(SelectionFormat::Plain);
        let code_trimmed = code.trim_end_matches('\n');
        // The source wraps the (trailing-newline-trimmed) selected code in a
        // fenced block carrying the language; the block arm adds one trailing
        // newline.
        assert_eq!(
            block.selected_text(SelectionFormat::Source),
            format!("```rust\n{}\n```\n", code_trimmed)
        );
        assert!(
            block
                .selected_text(SelectionFormat::Source)
                .starts_with("```rust\n")
        );
        assert!(
            block
                .selected_text(SelectionFormat::Source)
                .trim_end()
                .ends_with("\n```")
        );
    }

    #[test]
    fn code_block_selected_source_without_lang() {
        let block = selected_code_block("plain\n", None);
        let code_trimmed = block.selected_text(SelectionFormat::Plain);
        let code_trimmed = code_trimmed.trim_end_matches('\n');
        assert_eq!(
            block.selected_text(SelectionFormat::Source),
            format!("```\n{}\n```\n", code_trimmed)
        );
    }

    /// A fence or a code span must be longer than any run of backticks in the
    /// code, or the code ends early where the copied Markdown is rendered.
    #[test]
    fn code_with_backticks_is_copied_as_the_same_code() {
        let code = "Run it:\n\n```sh\nls\n```";
        let block = selected_code_block(code, Some("md"));
        let expected = format!("````md\n{code}\n````");
        assert_eq!(
            block.selected_text(SelectionFormat::Source),
            format!("{expected}\n")
        );
        assert_eq!(block.to_markdown(), expected);

        let copied = |text: &str| {
            let marks = [(0..text.len(), TextMark::default().code())];
            reconstruct_markdown(text, &marks, 0..text.len())
        };
        assert_eq!(copied("a`b"), "``a`b``");
        assert_eq!(copied("a``b`c"), "```a``b`c```");
        assert_eq!(copied("`ls`"), "`` `ls` ``");

        for source in [&expected, &copied("a`b"), &copied("`ls`")] {
            let document =
                crate::text::format::markdown::parse(source, &mut NodeContext::default()).unwrap();
            assert_eq!(&document.to_markdown(), source);
        }
    }

    #[test]
    fn copied_image_keeps_its_link() {
        let source = "Build [![passing](badge.svg)](https://example.com/ci) on main";
        let document =
            crate::text::format::markdown::parse(source, &mut NodeContext::default()).unwrap();
        assert_eq!(document.blocks[0].to_markdown(), source);

        // The same for a selection from the text before the image to the text after it.
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected a paragraph");
        };
        for (state, text) in [
            (&paragraph.children[1].state, "Build "),
            (&paragraph.state, " on main"),
        ] {
            let mut state = state.lock().unwrap();
            state.set_text(text.into());
            state.selection = Some((0..text.len()).into());
        }
        assert_eq!(paragraph.selected_source(), source);

        // A reference link keeps its label where a title goes. That is none.
        let source = "Build [![passing](badge.svg)][ci]\n\n[ci]: https://example.com/ci";
        let document =
            crate::text::format::markdown::parse(source, &mut NodeContext::default()).unwrap();
        let copied = document.blocks[0].to_markdown();
        assert!(!copied.contains("\"ci\""), "{copied}");
    }

    #[test]
    fn document_selected_source_joins_blocks_with_blank_line() {
        use crate::text::document::ParsedDocument;

        // A heading, a paragraph, and a two-item ordered list, each fully
        // selected. Top-level blocks must be separated by a blank line so the
        // copied Markdown re-renders with the same structure.
        let document = ParsedDocument {
            source: String::new().into(),
            footnotes: None,
            blocks: vec![
                BlockNode::Heading {
                    level: 1,
                    children: selected_paragraph("Title"),
                    span: None,
                },
                BlockNode::Paragraph(selected_paragraph("A paragraph.")),
                selected_code_block("let x = 1;\n", Some("rust")),
                BlockNode::List {
                    ordered: true,
                    start: Some(1),
                    span: None,
                    children: vec![
                        BlockNode::ListItem {
                            children: vec![BlockNode::Paragraph(selected_paragraph("one"))],
                            spread: false,
                            checked: None,
                            task_marker: None,
                            span: None,
                        },
                        BlockNode::ListItem {
                            children: vec![BlockNode::Paragraph(selected_paragraph("two"))],
                            spread: false,
                            checked: None,
                            task_marker: None,
                            span: None,
                        },
                    ],
                },
            ]
            .into(),
        };

        assert_eq!(
            document.selected_text(SelectionFormat::Source, None, [false; 2]),
            "# Title\n\nA paragraph.\n\n```rust\nlet x = 1;\n```\n\n1. one\n2. two"
        );
    }

    #[test]
    fn code_block_equality_includes_code_content() {
        let first = CodeBlock::new("let value = 1;".into(), Some("rust".into()), None::<Span>);
        let second = CodeBlock::new("let value = 2;".into(), Some("rust".into()), None::<Span>);

        assert_ne!(first, second);
    }
}
