use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{DefiniteLength, Hsla, SharedString, TextAlign, px, relative};
use html5ever::tendril::TendrilSink;
use html5ever::{LocalName, ParseOpts, local_name, parse_document};
use markup5ever_rcdom::{Node, NodeData, RcDom};

use crate::text::document::ParsedDocument;
use crate::text::node::{
    self, BlockNode, CodeBlock, ColumnumnAlign, ImageNode, InlineNode, LinkMark, NodeContext,
    Paragraph, Span, Table, TableRow, TextMark, VerticalAlign,
};

const BLOCK_ELEMENTS: [&str; 36] = [
    "html",
    "body",
    "head",
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "summary",
    "dialog",
    "div",
    "dl",
    "dt",
    "dd",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "main",
    "nav",
    "ol",
    "p",
    "section",
    "table",
    "ul",
    "style",
    "script",
];

/// A paragraph under construction. A literal line feed is content; only a
/// trailing HTML break is removed when the complete text block is taken.
#[derive(Default)]
struct HtmlParagraph {
    content: Paragraph,
    starts_with_block: bool,
    ends_with_break: bool,
}

impl HtmlParagraph {
    fn push(&mut self, node: InlineNode) {
        self.content.push(node);
        self.ends_with_break = false;
    }

    fn push_str(&mut self, text: &str) {
        if !text.is_empty() {
            self.content.push_str(text);
            self.ends_with_break = false;
        }
    }

    fn push_image(&mut self, image: ImageNode) {
        self.push(InlineNode::image(image));
    }

    fn push_break(&mut self) {
        self.content.push(InlineNode::new("\n"));
        self.ends_with_break = true;
    }

    /// Ends the line of the text so far, where a block starts or ends.
    fn end_line(&mut self) {
        if self.content.is_empty() {
            self.starts_with_block = true;
        } else if !self.ends_with_break
            && !self
                .content
                .children
                .last()
                .is_some_and(|node| node.text.ends_with('\n'))
        {
            self.push_break();
        }
    }

    fn take(&mut self) -> Paragraph {
        if self.ends_with_break {
            trim_trailing_break(&mut self.content);
        }
        self.starts_with_block = false;
        self.ends_with_break = false;
        self.content.take()
    }
}

/// Parse HTML into AST Node.
pub(crate) fn parse(source: &str, cx: &mut NodeContext) -> Result<ParsedDocument, SharedString> {
    let opts = ParseOpts {
        ..Default::default()
    };

    let bytes = cleanup_html(&source);
    let mut cursor = std::io::Cursor::new(bytes);
    // Ref
    // https://github.com/servo/html5ever/blob/main/rcdom/examples/print-rcdom.rs
    let dom = parse_document(RcDom::default(), opts)
        .from_utf8()
        .read_from(&mut cursor)
        .map_err(|e| SharedString::from(format!("{:?}", e)))?;

    let mut paragraph = HtmlParagraph::default();
    // NOTE: The outer paragraph is not used.
    let node: BlockNode =
        parse_node(&dom.document, &mut paragraph, cx).unwrap_or(BlockNode::Unknown);
    let node = node.compact();

    Ok(ParsedDocument {
        source: source.to_string().into(),
        footnotes: None,
        blocks: Arc::new(vec![node]),
    })
}

fn cleanup_html(source: &str) -> Vec<u8> {
    let mut w = std::io::Cursor::new(vec![]);
    let mut r = std::io::Cursor::new(source);
    let mut minify = super::html5minify::Minifier::new(&mut w);
    minify.omit_doctype(true);
    if let Ok(()) = minify.minify(&mut r) {
        w.into_inner()
    } else {
        source.bytes().collect()
    }
}

fn attr_value(attrs: &RefCell<Vec<html5ever::Attribute>>, name: LocalName) -> Option<String> {
    attrs.borrow().iter().find_map(|attr| {
        if attr.name.local == name {
            Some(attr.value.to_string())
        } else {
            None
        }
    })
}

/// The `align` attribute of a block element (`<p align="center">`), which
/// browsers still map to `text-align`.
fn block_align(attrs: &RefCell<Vec<html5ever::Attribute>>) -> Option<TextAlign> {
    let value = attr_value(attrs, local_name!("align"))?;
    match value.trim().to_ascii_lowercase().as_str() {
        "left" => Some(TextAlign::Left),
        "center" | "middle" => Some(TextAlign::Center),
        "right" => Some(TextAlign::Right),
        _ => None,
    }
}

/// Wraps `node` in a root that lines its text up by `align`, if any.
fn aligned(node: BlockNode, align: Option<TextAlign>) -> BlockNode {
    match align {
        Some(align) => BlockNode::Root {
            children: vec![node],
            align: Some(align),
            indent: false,
            span: None,
        },
        None => node,
    }
}

/// Default `<mark>` background when the tag has no usable color.
pub(super) fn default_mark_color() -> Hsla {
    gpui::rgb(0xfef08a).into()
}

/// Get the highlight background color for a `<mark>` element.
///
/// Reads the `color` attribute first, then the `background-color` declaration
/// from the `style` attribute. Base accepts CSS hex plus common named colors.
fn mark_color(attrs: &RefCell<Vec<html5ever::Attribute>>) -> Option<Hsla> {
    mark_color_from_values(
        attr_value(attrs, local_name!("color")).as_deref(),
        attr_value(attrs, local_name!("style")).as_deref(),
    )
}

/// Resolve a `<mark>` color from raw `color` / `style` attribute values.
///
/// Same rules as the block HTML path: `color` wins, then
/// `style="background-color: …"`.
pub(super) fn mark_color_from_values(color: Option<&str>, style: Option<&str>) -> Option<Hsla> {
    if let Some(value) = color
        && let Some(color) = parse_mark_color(value.trim())
    {
        return Some(color);
    }

    style.and_then(|css_text| parse_mark_color(style_attrs(css_text).get("background-color")?))
}

fn parse_mark_color(value: &str) -> Option<Hsla> {
    if value.starts_with('#') {
        return gpui::Rgba::try_from(value).ok().map(Into::into);
    }
    match value.to_ascii_lowercase().as_str() {
        "black" => Some(gpui::rgb(0x000000).into()),
        "white" => Some(gpui::rgb(0xffffff).into()),
        "blue" => Some(gpui::rgb(0x3b82f6).into()),
        "yellow" => Some(gpui::rgb(0xfacc15).into()),
        _ => None,
    }
}

/// Get style properties to HashMap
/// TODO: Use cssparser to parse style attribute.
fn style_attrs(css_text: &str) -> HashMap<String, String> {
    let mut styles = HashMap::new();
    for decl in css_text.split(';') {
        let mut parts = decl.splitn(2, ':');
        if let (Some(key), Some(value)) = (parts.next(), parts.next()) {
            styles.insert(key.trim().to_lowercase(), value.trim().to_string());
        }
    }

    styles
}

/// Parse length value from style attribute.
///
/// When is percentage, it will be converted to relative length.
/// Else, it will be converted to pixels.
fn value_to_length(value: &str) -> Option<DefiniteLength> {
    if value.ends_with("%") {
        value
            .trim_end_matches("%")
            .parse::<f32>()
            .ok()
            .map(|v| relative(v / 100.))
    } else {
        value
            .trim_end_matches("px")
            .parse()
            .ok()
            .map(|v| px(v).into())
    }
}

/// Get width, height from attributes or parse them from style attribute.
fn attr_vertical_align(attrs: &RefCell<Vec<html5ever::Attribute>>) -> VerticalAlign {
    attr_value(attrs, local_name!("align"))
        .and_then(|align| VerticalAlign::from_html_align(&align))
        .unwrap_or_default()
}

fn attr_width_height(
    attrs: &RefCell<Vec<html5ever::Attribute>>,
) -> (Option<DefiniteLength>, Option<DefiniteLength>) {
    let mut width = None;
    let mut height = None;

    if let Some(value) = attr_value(attrs, local_name!("width")) {
        width = value_to_length(&value);
    }

    if let Some(value) = attr_value(attrs, local_name!("height")) {
        height = value_to_length(&value);
    }

    if width.is_none() || height.is_none() {
        let styles = attr_value(attrs, local_name!("style"))
            .map(|css_text| style_attrs(&css_text))
            .unwrap_or_default();
        if width.is_none() {
            width = styles.get("width").and_then(|v| value_to_length(&v));
        }
        if height.is_none() {
            height = styles.get("height").and_then(|v| value_to_length(&v));
        }
    }

    (width, height)
}

/// The rows of a table while it is parsed, and the cells in them that span
/// more than one column or row.
#[derive(Default)]
struct TableRows {
    rows: Vec<TableRow>,
    /// In the order of the cells.
    spans: Vec<CellSpan>,
    /// The index in `rows` that each `<thead>`, `<tbody>` or `<tfoot>` after
    /// the first span starts at.
    sections: Vec<usize>,
}

struct CellSpan {
    row: usize,
    cell: usize,
    columns: usize,
    rows: usize,
}

/// How far to the right a cell can cover the rows below it. Each row looks at
/// all the columns covered.
const MAX_COVERED_COLUMNS: usize = 1000;

/// How many empty cells the spans of a table make at most, for each of its
/// rows. A few bytes of HTML can span any number of columns.
const MAX_EMPTY_CELLS_PER_ROW: usize = 64;

impl TableRows {
    /// Starts a `<thead>`, `<tbody>` or `<tfoot>`, where no cell reaches into.
    fn start_section(&mut self) {
        if !self.spans.is_empty() {
            self.sections.push(self.rows.len());
        }
    }

    /// Notes what the cell at index `cell` of the next row spans.
    fn add_span(&mut self, cell: usize, attrs: &RefCell<Vec<html5ever::Attribute>>) {
        let (mut columns, mut rows) = (1, 1);
        for attr in attrs.borrow().iter() {
            let span = || attr.value.trim().parse::<usize>().ok();
            // The limits are those of the HTML standard.
            if attr.name.local == local_name!("colspan") {
                columns = span().unwrap_or(1).clamp(1, 1000);
            } else if attr.name.local == local_name!("rowspan") {
                rows = match span() {
                    Some(0) => usize::MAX,
                    rows => rows.unwrap_or(1).min(65534),
                };
            }
        }
        if columns > 1 || rows > 1 {
            self.spans.push(CellSpan {
                row: self.rows.len(),
                cell,
                columns,
                rows,
            });
        }
    }

    /// The rows, with empty cells where a span moves the cells after it.
    fn finish(self) -> Vec<TableRow> {
        if self.spans.is_empty() {
            return self.rows;
        }

        // The column that each cell starts at, and the one after each row.
        let mut starts = vec![];
        let mut ends = Vec::with_capacity(self.rows.len());
        // How many more rows a cell above still covers, by column.
        let mut covered: Vec<usize> = vec![];
        let mut spans = self.spans.into_iter().peekable();
        let mut sections = self.sections.into_iter().peekable();
        for (row_ix, row) in self.rows.iter().enumerate() {
            while sections.next_if_eq(&row_ix).is_some() {
                covered.clear();
            }
            let mut column = 0;
            for cell_ix in 0..row.children.len() {
                column = next_free_column(&covered, column);
                starts.push(column);
                let span = spans.next_if(|span| (span.row, span.cell) == (row_ix, cell_ix));
                let (columns, rows) = span.map_or((1, 1), |span| (span.columns, span.rows));
                let end = column + columns;
                let covered_end = end.min(MAX_COVERED_COLUMNS);
                if rows > 1 && column < covered_end {
                    covered.resize(covered.len().max(covered_end), 0);
                    for covered in &mut covered[column..covered_end] {
                        *covered = rows.max(*covered);
                    }
                }
                column = end;
            }
            ends.push(next_free_column(&covered, column));
            for rows in &mut covered {
                *rows = rows.saturating_sub(1);
            }
        }

        // A column that no cell starts at shows nothing.
        let mut columns = starts.clone();
        columns.sort_unstable();
        columns.dedup();
        let mut empty_cells = self.rows.len() * MAX_EMPTY_CELLS_PER_ROW;
        let mut fill_up_to = |row: &mut TableRow, column: usize| {
            let index = columns.partition_point(|start| *start < column);
            let missing = index.saturating_sub(row.children.len()).min(empty_cells);
            empty_cells -= missing;
            let len = row.children.len() + missing;
            row.children.resize_with(len, Default::default);
        };
        let mut starts = starts.into_iter();
        self.rows
            .into_iter()
            .zip(ends)
            .filter(|(cells, _)| !cells.children.is_empty())
            .map(|(cells, end)| {
                let mut row = TableRow::default();
                for (cell, column) in cells.children.into_iter().zip(&mut starts) {
                    fill_up_to(&mut row, column);
                    row.children.push(cell);
                }
                fill_up_to(&mut row, end);
                row
            })
            .collect()
    }
}

/// The first column from `column` on that no cell above covers.
fn next_free_column(covered: &[usize], mut column: usize) -> usize {
    while covered.get(column).is_some_and(|rows| *rows > 0) {
        column += 1;
    }
    column
}

fn parse_table_row(table: &mut TableRows, node: &Rc<Node>) {
    let mut row = TableRow::default();
    let mut count = 0;
    for child in node.children.borrow().iter() {
        match child.data {
            NodeData::Element {
                ref name,
                ref attrs,
                ..
            } if name.local == local_name!("td") || name.local == local_name!("th") => {
                // An empty cell keeps its place, so the cells after it stay in
                // their columns, as a Markdown table's empty cells do.
                count += 1;
                parse_table_cell(&mut row, child, attrs);
                if !attrs.borrow().is_empty() {
                    table.add_span(row.children.len() - 1, attrs);
                }
            }
            _ => {}
        }
    }

    // A row without cells is one that a cell above can cover.
    let is_row = |node: &Node| matches!(&node.data, NodeData::Element { name, .. } if name.local == local_name!("tr"));
    if count > 0 || (!table.spans.is_empty() && is_row(node)) {
        table.rows.push(row);
    }
}

fn parse_table_cell(
    row: &mut node::TableRow,
    node: &Rc<Node>,
    attrs: &RefCell<Vec<html5ever::Attribute>>,
) {
    let mut paragraph = HtmlParagraph::default();
    for child in node.children.borrow().iter() {
        parse_paragraph(&mut paragraph, child);
    }
    let align = match block_align(attrs) {
        Some(TextAlign::Left) => ColumnumnAlign::Left,
        Some(TextAlign::Center) => ColumnumnAlign::Center,
        Some(TextAlign::Right) => ColumnumnAlign::Right,
        None => ColumnumnAlign::None,
    };
    let table_cell = node::TableCell {
        children: paragraph.take(),
        align,
    };
    row.children.push(table_cell);
}

/// Trim text but leave at least one space.
///
/// - Before: " \r\n Hello world \t "
/// - After: " Hello world "
#[allow(dead_code)]
fn trim_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());

    for (i, c) in text.chars().enumerate() {
        if c.is_whitespace() {
            if i > 0 && out.ends_with(' ') {
                continue;
            }
        }
        out.push(c);
    }

    out
}

fn parse_paragraph(paragraph: &mut HtmlParagraph, node: &Rc<Node>) {
    fn push_merged(
        paragraph: &mut HtmlParagraph,
        text: String,
        marks: Vec<(Range<usize>, TextMark)>,
        new_mark: Option<TextMark>,
    ) {
        if text.is_empty() {
            return;
        }
        let mut node = InlineNode::new(text).marks(marks);
        if let Some(new_mark) = new_mark {
            let len = node.text.len();
            if let Some(last) = node.marks.last_mut()
                && last.0.start == 0
                && last.0.end == len
            {
                last.1.merge(new_mark);
            } else {
                node.marks.push((0..node.text.len(), new_mark));
            }
        }
        paragraph.push(node);
    }

    fn merge_children_with_mark(
        node: &Node,
        paragraph: &mut HtmlParagraph,
        new_mark: Option<TextMark>,
    ) {
        let mut merged_text = String::new();
        let mut merged_marks = Vec::new();
        let mut ends_with_break = None;

        for child in node.children.borrow().iter() {
            let mut child_paragraph = HtmlParagraph::default();
            parse_paragraph(&mut child_paragraph, &child);

            if !child_paragraph.content.is_empty() {
                // The child's first block had no preceding text of its own.
                // Its line break belongs to the text before the inline wrapper.
                if child_paragraph.starts_with_block {
                    if merged_text.is_empty() {
                        paragraph.end_line();
                    } else if !merged_text.ends_with('\n') {
                        merged_text.push('\n');
                    }
                }
                ends_with_break = Some(child_paragraph.ends_with_break);
            }
            for node in child_paragraph.content.children {
                let offset = merged_text.len();
                merged_text.push_str(&node.text);
                for (range, child_mark) in node.marks {
                    merged_marks.push((range.start + offset..range.end + offset, child_mark));
                }

                if let Some(mut image) = node.image {
                    if let Some(link_mark) = new_mark.as_ref().and_then(|mark| mark.link.clone()) {
                        image.link = Some(link_mark);
                    }

                    push_merged(
                        paragraph,
                        std::mem::take(&mut merged_text),
                        std::mem::take(&mut merged_marks),
                        new_mark.clone(),
                    );

                    paragraph.push(InlineNode::image(image));
                }
            }
        }

        push_merged(paragraph, merged_text, merged_marks, new_mark);
        if let Some(ends_with_break) = ends_with_break {
            paragraph.ends_with_break = ends_with_break;
        }
    }

    match &node.data {
        NodeData::Text { contents } => {
            let part = &contents.borrow();
            paragraph.push_str(&part);
        }
        NodeData::Element { name, attrs, .. } => match name.local {
            local_name!("em") | local_name!("i") | local_name!("var") => {
                merge_children_with_mark(node, paragraph, Some(TextMark::default().italic()));
            }
            local_name!("strong") | local_name!("b") => {
                merge_children_with_mark(node, paragraph, Some(TextMark::default().bold()));
            }
            local_name!("del") | local_name!("s") | local_name!("strike") => {
                merge_children_with_mark(
                    node,
                    paragraph,
                    Some(TextMark::default().strikethrough()),
                );
            }
            local_name!("u") | local_name!("ins") => {
                merge_children_with_mark(node, paragraph, Some(TextMark::default().underline()));
            }
            local_name!("sup") => {
                merge_children_with_mark(node, paragraph, Some(TextMark::default().superscript()));
            }
            local_name!("sub") => {
                merge_children_with_mark(node, paragraph, Some(TextMark::default().subscript()));
            }
            local_name!("code") | local_name!("kbd") | local_name!("samp") | local_name!("tt") => {
                merge_children_with_mark(node, paragraph, Some(TextMark::default().code()));
            }
            local_name!("mark") => {
                let color = mark_color(&attrs).unwrap_or_else(default_mark_color);
                merge_children_with_mark(
                    node,
                    paragraph,
                    Some(TextMark::default().highlight(color)),
                );
            }
            local_name!("a") => {
                // Without an address, as an anchor to jump to, it is no link.
                let link_mark = attr_value(&attrs, local_name!("href"))
                    .filter(|href| !href.is_empty())
                    .map(|href| {
                        TextMark::default().link(LinkMark {
                            url: href.into(),
                            title: attr_value(&attrs, local_name!("title")).map(Into::into),
                            ..Default::default()
                        })
                    });

                merge_children_with_mark(node, paragraph, link_mark);
            }
            local_name!("q") => {
                let depth = quote_depth(node);
                let (open, close) = quote_marks(depth);
                paragraph.push_str(open);
                merge_children_with_mark(node, paragraph, None);
                paragraph.push_str(close);
            }
            local_name!("br") => {
                paragraph.push_break();
            }
            local_name!("style") | local_name!("script") | local_name!("title") => {}
            local_name!("img") => {
                let Some(src) = attr_value(attrs, local_name!("src")) else {
                    if cfg!(debug_assertions) {
                        tracing::warn!("Image node missing src attribute");
                    }
                    return;
                };

                let alt = attr_value(attrs, local_name!("alt"));
                let title = attr_value(attrs, local_name!("title"));
                let (width, height) = attr_width_height(attrs);
                let vertical_align = attr_vertical_align(attrs);

                paragraph.push_image(ImageNode {
                    url: src.into(),
                    alt: alt.map(Into::into),
                    width,
                    height,
                    vertical_align,
                    title: title.map(Into::into),
                    ..Default::default()
                });
            }
            // A block where only inline content fits, as in a table cell, keeps
            // its text on lines of its own.
            _ if matches!(name.local.as_ref(), "li" | "pre" | "center" | "tr")
                || BLOCK_ELEMENTS.contains(&name.local.as_ref()) =>
            {
                paragraph.end_line();
                for child in node.children.borrow().iter() {
                    parse_paragraph(paragraph, child);
                }
                paragraph.end_line();
            }
            _ => {
                merge_children_with_mark(node, paragraph, None);
            }
        },
        _ => {
            merge_children_with_mark(node, paragraph, None);
        }
    }
}

/// The quotation marks of a `<q>` nested in `depth` others: double outside,
/// single inside, alternating as the English quote pairs of CSS `quotes`.
pub(super) fn quote_marks(depth: usize) -> (&'static str, &'static str) {
    if depth % 2 == 0 {
        ("\u{201C}", "\u{201D}")
    } else {
        ("\u{2018}", "\u{2019}")
    }
}

/// How many `<q>` elements enclose `node`.
fn quote_depth(node: &Node) -> usize {
    let mut depth = 0;
    let mut parent = node.parent.take();
    node.parent.set(parent.clone());
    while let Some(weak) = parent {
        let Some(current) = weak.upgrade() else { break };
        if let NodeData::Element { name, .. } = &current.data
            && name.local == local_name!("q")
        {
            depth += 1;
        }
        parent = current.parent.take();
        current.parent.set(parent.clone());
    }
    depth
}

fn parse_node(
    node: &Rc<Node>,
    paragraph: &mut HtmlParagraph,
    cx: &mut NodeContext,
) -> Option<BlockNode> {
    match node.data {
        NodeData::Text { ref contents } => {
            let text = contents.borrow().to_string();
            if text.len() > 0 {
                paragraph.push_str(&text);
            }

            None
        }
        NodeData::Element {
            ref name,
            ref attrs,
            ..
        } => match name.local {
            // A line break inside the paragraph being built, as a markdown
            // hard break becomes. As a block of its own it landed apart from
            // the text on both sides, which then stayed on one line.
            local_name!("br") => {
                paragraph.push_break();
                None
            }
            local_name!("h1")
            | local_name!("h2")
            | local_name!("h3")
            | local_name!("h4")
            | local_name!("h5")
            | local_name!("h6") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);

                let level = name
                    .local
                    .chars()
                    .last()
                    .unwrap_or('6')
                    .to_digit(10)
                    .unwrap_or(6) as u8;

                let mut paragraph = HtmlParagraph::default();
                for child in node.children.borrow().iter() {
                    parse_paragraph(&mut paragraph, child);
                }

                let heading = aligned(
                    BlockNode::Heading {
                        level,
                        children: paragraph.take(),
                        span: None,
                    },
                    block_align(attrs),
                );
                if children.len() > 0 {
                    children.push(heading);

                    Some(BlockNode::Root {
                        children,
                        align: None,
                        indent: false,
                        span: None,
                    })
                } else {
                    Some(heading)
                }
            }
            local_name!("ul") | local_name!("ol") => {
                let ordered = name.local == local_name!("ol");
                let start = ordered
                    .then(|| attr_value(attrs, local_name!("start")))
                    .flatten()
                    .and_then(|start| start.trim().parse().ok());
                let mut before = vec![];
                consume_paragraph(&mut before, paragraph);
                let children = consume_children_nodes(node, paragraph, cx);
                Some(after_text(
                    before,
                    BlockNode::List {
                        children,
                        ordered,
                        start,
                        span: None,
                    },
                ))
            }
            local_name!("li") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);

                let mut ends_with_break = false;
                for child in node.children.borrow().iter() {
                    let mut child_paragraph = HtmlParagraph::default();
                    if let Some(child_node) = parse_node(child, &mut child_paragraph, cx) {
                        children.push(child_node);
                        ends_with_break = false;
                    }
                    if !child_paragraph.content.is_empty() {
                        ends_with_break = child_paragraph.ends_with_break;
                        // If last child is paragraph, merge child
                        if let Some(last_child) = children.last_mut() {
                            if let BlockNode::Paragraph(last_paragraph) = last_child {
                                last_paragraph.merge(child_paragraph.content);
                                continue;
                            }
                        }

                        children.push(BlockNode::Paragraph(child_paragraph.content));
                    }
                }

                if ends_with_break && let Some(BlockNode::Paragraph(last)) = children.last_mut() {
                    trim_trailing_break(last);
                }
                consume_paragraph(&mut children, paragraph);

                Some(BlockNode::ListItem {
                    children,
                    spread: false,
                    checked: None,
                    task_marker: None,
                    span: None,
                })
            }
            local_name!("table") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);

                let mut rows = TableRows::default();
                // A footer is drawn after the body wherever it sits in the
                // source, as a browser lays out `table-footer-group` rows.
                let mut footers = vec![];
                for child in node.children.borrow().iter() {
                    match child.data {
                        NodeData::Element { ref name, .. }
                            if name.local == local_name!("tbody")
                                || name.local == local_name!("thead") =>
                        {
                            rows.start_section();
                            for sub_child in child.children.borrow().iter() {
                                parse_table_row(&mut rows, &sub_child);
                            }
                        }
                        NodeData::Element { ref name, .. }
                            if name.local == local_name!("tfoot") =>
                        {
                            footers.push(child.clone());
                        }
                        _ => {
                            parse_table_row(&mut rows, &child);
                        }
                    }
                }
                for footer in footers {
                    rows.start_section();
                    for row in footer.children.borrow().iter() {
                        parse_table_row(&mut rows, row);
                    }
                }
                consume_paragraph(&mut children, paragraph);

                let table = BlockNode::Table(Table {
                    children: rows.finish(),
                    ..Default::default()
                });
                if children.len() > 0 {
                    children.push(table);
                    Some(BlockNode::Root {
                        children,
                        align: None,
                        indent: false,
                        span: None,
                    })
                } else {
                    Some(table)
                }
            }
            local_name!("blockquote") => {
                let mut before = vec![];
                consume_paragraph(&mut before, paragraph);
                let children = consume_children_nodes(node, paragraph, cx);
                Some(after_text(
                    before,
                    BlockNode::Blockquote {
                        children,
                        span: None,
                    },
                ))
            }
            local_name!("pre") => {
                let mut code = HtmlParagraph::default();
                for child in node.children.borrow().iter() {
                    parse_paragraph(&mut code, child);
                }
                let code = code.content.take().text();
                // A browser does not draw a line after the last line feed or
                // `<br>`; a fenced code block's code has no final line feed.
                let code = code.strip_suffix('\n').unwrap_or(&code);
                if code.is_empty() {
                    return None;
                }

                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);
                let code_block = BlockNode::CodeBlock(CodeBlock::new(
                    code.to_string().into(),
                    pre_lang(node, attrs).map(Into::into),
                    None::<Span>,
                ));
                if children.is_empty() {
                    Some(code_block)
                } else {
                    children.push(code_block);
                    Some(BlockNode::Root {
                        children,
                        align: None,
                        indent: false,
                        span: None,
                    })
                }
            }
            local_name!("hr") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);
                children.push(BlockNode::HorizontalRule { span: None });

                Some(BlockNode::Root {
                    children,
                    align: None,
                    indent: false,
                    span: None,
                })
            }
            local_name!("style") | local_name!("script") | local_name!("title") => None,
            _ => {
                if BLOCK_ELEMENTS.contains(&name.local.trim()) {
                    let mut children: Vec<BlockNode> = vec![];

                    // Case:
                    //
                    // Hello <p>Inner text of block element</p> World

                    // Insert before text as a node -- The "Hello"
                    consume_paragraph(&mut children, paragraph);

                    // Inner of the block element -- The "Inner text of block element"
                    let mut inner: Vec<BlockNode> = vec![];
                    for child in node.children.borrow().iter() {
                        if let Some(child_node) = parse_node(child, paragraph, cx) {
                            inner.push(child_node);
                        }
                    }
                    consume_paragraph(&mut inner, paragraph);

                    let align = block_align(attrs);
                    let indent = name.local == local_name!("dd");
                    if !inner.is_empty() && (align.is_some() || indent) {
                        children.push(BlockNode::Root {
                            children: inner,
                            align,
                            indent,
                            span: None,
                        });
                    } else {
                        children.extend(inner);
                    }

                    if children.is_empty() {
                        None
                    } else {
                        Some(BlockNode::Root {
                            children,
                            align: None,
                            indent: false,
                            span: None,
                        })
                    }
                } else {
                    // Others to as Inline
                    parse_paragraph(paragraph, node);

                    if paragraph.content.is_image() {
                        Some(BlockNode::Paragraph(paragraph.take()))
                    } else {
                        None
                    }
                }
            }
        },
        NodeData::Document => {
            let children = consume_children_nodes(node, paragraph, cx);
            Some(BlockNode::Root {
                children,
                align: None,
                indent: false,
                span: None,
            })
        }
        NodeData::Doctype { .. }
        | NodeData::Comment { .. }
        | NodeData::ProcessingInstruction { .. } => None,
    }
}

/// The language named by a `language-x` or `lang-x` class, on the `<code>`
/// inside a `<pre>` or else on the `<pre>`.
fn pre_lang(pre: &Node, pre_attrs: &RefCell<Vec<html5ever::Attribute>>) -> Option<String> {
    fn class_lang(attrs: &RefCell<Vec<html5ever::Attribute>>) -> Option<String> {
        attr_value(attrs, local_name!("class"))?
            .split_whitespace()
            .find_map(|class| {
                class
                    .strip_prefix("language-")
                    .or_else(|| class.strip_prefix("lang-"))
                    .filter(|lang| !lang.is_empty())
                    .map(str::to_string)
            })
    }

    pre.children
        .borrow()
        .iter()
        .find_map(|child| match &child.data {
            NodeData::Element { name, attrs, .. } if name.local == local_name!("code") => {
                class_lang(attrs)
            }
            _ => None,
        })
        .or_else(|| class_lang(pre_attrs))
}

fn consume_children_nodes(
    node: &Node,
    paragraph: &mut HtmlParagraph,
    cx: &mut NodeContext,
) -> Vec<BlockNode> {
    let mut children = vec![];
    consume_paragraph(&mut children, paragraph);
    for child in node.children.borrow().iter() {
        // Text and inline elements next to each other make one paragraph,
        // which ends where a block or a list item starts.
        if matches!(&child.data, NodeData::Element { name, .. }
            if name.local == local_name!("li")
                || BLOCK_ELEMENTS.contains(&name.local.as_ref()))
        {
            consume_paragraph(&mut children, paragraph);
        }
        if let Some(child_node) = parse_node(child, paragraph, cx) {
            children.push(child_node);
        }
    }
    consume_paragraph(&mut children, paragraph);

    children
}

/// `block`, after the blocks of the text that stands `before` it in the
/// element around both.
fn after_text(mut before: Vec<BlockNode>, block: BlockNode) -> BlockNode {
    if before.is_empty() {
        return block;
    }
    before.push(block);
    BlockNode::Root {
        children: before,
        align: None,
        indent: false,
        span: None,
    }
}

fn consume_paragraph(children: &mut Vec<BlockNode>, paragraph: &mut HtmlParagraph) {
    if paragraph.content.is_empty() {
        return;
    }

    children.push(BlockNode::Paragraph(paragraph.take()));
}

/// Drops one trailing HTML break after the parser has established its
/// provenance. The break may be a separate node or part of a marked run.
/// A standalone break is retained for Markdown's inline-HTML parser.
fn trim_trailing_break(paragraph: &mut Paragraph) {
    if let [only] = paragraph.children.as_slice()
        && only.text == "\n"
    {
        return;
    }
    let Some(last) = paragraph.children.last_mut() else {
        return;
    };
    let Some(text) = last.text.strip_suffix('\n').map(str::to_string) else {
        return;
    };
    if text.is_empty() {
        paragraph.children.pop();
        return;
    }
    let len = text.len();
    last.text = text.into();
    last.marks.retain_mut(|(range, _)| {
        range.end = range.end.min(len);
        range.start < range.end
    });
}

#[cfg(test)]
mod tests {
    use gpui::{TextAlign, px, relative};
    use std::sync::Arc;

    use crate::text::{
        document::ParsedDocument,
        node::{BlockNode, ImageNode, InlineNode, NodeContext, Paragraph, TextScript},
    };

    use super::trim_text;

    #[test]
    fn test_cleanup_html() {
        let html = r#"<p>
            and
            <code>code</code>
            text
        </p>"#;
        let cleaned = super::cleanup_html(html);
        assert_eq!(
            String::from_utf8(cleaned).unwrap(),
            "<p>and <code>code</code> text"
        );

        let html = r#"<p>
            and
            <em>   <code>code</code>   <i>italic</i>   </em>
            text
        </p>"#;
        let cleaned = super::cleanup_html(html);
        assert_eq!(
            String::from_utf8(cleaned).unwrap(),
            "<p>and <em><code>code</code> <i>italic</i></em> text"
        );
    }

    /// The same tag is drawn alike in an HTML document and as inline HTML in a
    /// Markdown one.
    #[test]
    fn inline_tags_are_marked_as_in_markdown() {
        for html in [
            "<kbd>x</kbd>",
            "<samp>x</samp>",
            "<tt>x</tt>",
            "<ins>x</ins>",
            "<var>x</var>",
            "<strike>x</strike>",
            "<a href=\"https://example.com\">x</a>",
            "<a id=\"top\">x</a>",
        ] {
            let mark = |document: ParsedDocument| {
                let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                    panic!("expected a paragraph, got {:?}", document.blocks);
                };
                let mark = paragraph.children.last().unwrap().marks.first();
                mark.map(|(_, mark)| mark.clone()).unwrap_or_default()
            };
            let source = format!("Press {html}");
            let cx = &mut NodeContext::default();
            assert_eq!(
                mark(super::parse(&source, cx).unwrap()),
                mark(crate::text::format::markdown::parse(&source, cx).unwrap()),
                "{html}"
            );
        }
    }

    #[test]
    fn test_text_before_a_list_or_a_quote_stays_before_it() {
        for (html, markdown) in [
            (
                "<div>Buy:<ul><li>Milk</li><li>Tea</li></ul>Then rest.</div>",
                "Buy:\n\n- Milk\n- Tea\n\nThen rest.",
            ),
            ("Steps<ol><li>Go</li></ol>", "Steps\n\n1. Go"),
            ("Before<blockquote>Quote</blockquote>", "Before\n\n> Quote"),
        ] {
            let document = super::parse(html, &mut NodeContext::default()).unwrap();
            assert_eq!(document.to_markdown(), markdown, "{html}");
        }
    }

    /// The page title and the source of styles and scripts are not page text,
    /// wherever they stand.
    #[test]
    fn test_title_styles_and_scripts_are_not_drawn() {
        for (html, markdown) in [
            (
                "<html><head><title>Tab title</title></head><body><p>Hi</p></body></html>",
                "Hi",
            ),
            ("<div><style>p { color: red }</style><p>Hi</p></div>", "Hi"),
            ("<h1><style>h1 { margin: 0 }</style>Hi</h1>", "# Hi"),
            ("<p>Hi<span><script>track()</script></span></p>", "Hi"),
            (
                "<table><tr><td><style>td { margin: 0 }</style>Hi</td></tr></table>",
                "| Hi |\n| :-- |",
            ),
        ] {
            let document = super::parse(html, &mut NodeContext::default()).unwrap();
            assert_eq!(document.to_markdown(), markdown, "{html}");
        }
    }

    #[test]
    fn test_an_ordered_list_counts_from_its_start_attribute() {
        for (attributes, markdown) in [
            (r#" start="3""#, "3. A\n4. B"),
            (r#" start="0""#, "0. A\n1. B"),
            // Without a number it can count from, the list starts at 1.
            (r#" start="x""#, "1. A\n2. B"),
            ("", "1. A\n2. B"),
        ] {
            let html = format!("<ol{attributes}><li>A</li><li>B</li></ol>");
            let document = super::parse(&html, &mut NodeContext::default()).unwrap();
            assert_eq!(document.to_markdown(), markdown, "{html}");
        }
    }

    /// The code and language of the one code block `html` parses to.
    fn code_block(html: &str) -> (String, Option<String>) {
        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        let BlockNode::CodeBlock(code_block) = &document.blocks[0] else {
            panic!("expected one code block, got {:?}", document.blocks);
        };
        (
            code_block.code().to_string(),
            code_block.lang().map(|lang| lang.to_string()),
        )
    }

    #[test]
    fn test_pre_is_a_code_block() {
        assert_eq!(
            code_block("<pre>\nname    size\na.txt     12\nb.txt   3456\n</pre>"),
            ("name    size\na.txt     12\nb.txt   3456".to_string(), None)
        );

        let mut cx = NodeContext::default();
        // Text around it stays in paragraphs of its own.
        let document = super::parse("one<pre>two</pre>three", &mut cx).unwrap();
        assert_eq!(document.to_markdown(), "one\n\n```\ntwo\n```\n\nthree");

        // A Markdown HTML block takes the same path.
        let document =
            super::super::markdown::parse("<pre>\na  1\nbb 2\n</pre>\n", &mut cx).unwrap();
        assert_eq!(document.to_markdown(), "```\na  1\nbb 2\n```");

        // An empty `<pre>` draws nothing, as in a browser.
        let document = super::parse("<pre>\n</pre>", &mut cx).unwrap();
        assert!(
            !document.to_markdown().contains("```"),
            "{:?}",
            document.blocks
        );
    }

    #[test]
    fn test_pre_lang() {
        for (html, lang) in [
            (
                "<pre><code class=\"language-rust\">x</code></pre>",
                Some("rust"),
            ),
            (
                "<pre><code class=\"hljs lang-js\">x</code></pre>",
                Some("js"),
            ),
            (
                "<pre class=\"language-py\"><code>x</code></pre>",
                Some("py"),
            ),
            (
                "<pre class=\"language-py\"><code class=\"language-rust\">x</code></pre>",
                Some("rust"),
            ),
            ("<pre><code class=\"language-\">x</code></pre>", None),
            ("<pre><code class=\"rust\">x</code></pre>", None),
            ("<pre>x</pre>", None),
        ] {
            assert_eq!(code_block(html).1.as_deref(), lang, "{html}");
        }
    }

    #[test]
    fn test_pre_text_stays_text() {
        for (html, text) in [
            // Escaped markup is text, not elements.
            (
                "<pre>&lt;b&gt;bold&lt;/b&gt; &amp;amp;</pre>",
                "<b>bold</b> &amp;",
            ),
            // Spaces, tabs and line feeds stay as they are.
            ("<pre>  one\n\n\ttwo  </pre>", "  one\n\n\ttwo  "),
            // The parser drops only the line feed right after `<pre>`.
            ("<pre>\none</pre>", "one"),
            ("<pre>\n\none</pre>", "\none"),
            // A comment is left out, and the line feed after it kept.
            ("<pre><!-- note -->\none</pre>", "\none"),
            // Only the last line feed or `<br>` is dropped.
            ("<pre>one\n</pre>", "one"),
            ("<pre>one\n\n</pre>", "one\n"),
            ("<pre>one\n<br></pre>", "one\n"),
            ("<pre>one<br>\n</pre>", "one\n"),
        ] {
            assert_eq!(code_block(html).0, text, "{html}");
        }
    }

    #[test]
    fn test_pre_keeps_whitespace_in_nested_elements() {
        for (html, text) in [
            // Code in `<pre><code>` keeps its line feeds and indent.
            (
                "<pre><code>fn main() {\n    one();\n}\n</code></pre>",
                "fn main() {\n    one();\n}",
            ),
            // So does text deeper down, and the space between elements.
            (
                "<pre><code><b>one</b>  <i>two\n\tthree</i></code></pre>",
                "one  two\n\tthree",
            ),
            // The parser keeps a line feed after `<code>`, unlike `<pre>`.
            ("<pre><code>\none</code></pre>", "\none"),
            // Escaped markup is still text.
            ("<pre><code>&lt;b&gt; &amp;amp;</code></pre>", "<b> &amp;"),
        ] {
            assert_eq!(code_block(html).0, text, "{html}");
        }

        // Outside `<pre>`, whitespace is collapsed as before.
        assert_eq!(paragraph_text("<p><code>one\n   two</code></p>"), "one two");
    }

    #[test]
    fn test_trim_text() {
        assert_eq!(trim_text("  \n\tHello world \t\r "), " Hello world ",);
    }

    #[test]
    fn test_mark() {
        let mut cx = NodeContext::default();

        // `<mark>` is rendered as a highlight, kept as `==...==` in markdown.
        let html = r#"<p>Hello <mark>world</mark></p>"#;
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(node.to_markdown(), "Hello ==world==");

        let html = r#"<p><mark color="blue">blue</mark> and <mark style="background-color: #336699">hex</mark></p>"#;
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(node.to_markdown(), "==blue== and ==hex==");
    }

    #[test]
    fn test_keep_spaces() {
        let html = r#"<p>and <code>code</code> text</p>"#;
        let mut cx = NodeContext::default();
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(node.to_markdown(), "and `code` text");

        let html = r#"
            <div>
            <p>
                and
                <em>   <code>code</code>   <i>italic</i>   </em>
                text
            </p>
            <p>
                <img src="https://example.com/image.png" alt="Example" width="100" height="200" title="Example Image" />
            </p>
            <ul>
                <li>Item 1</li>
                <li>Item 2
                </li>
            </ul>
            </div>
        "#;
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(
            node.to_markdown(),
            indoc::indoc! {r#"
            and *`code` italic* text

            ![Example](https://example.com/image.png "Example Image")

            - Item 1
            - Item 2
            "#}
            .trim()
        );
    }

    /// The text of every cell, row by row, of the table `html` parses to.
    fn table_cells(html: &str) -> Vec<Vec<String>> {
        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        let BlockNode::Table(table) = &document.blocks[0] else {
            panic!("expected one table, got {:?}", document.blocks);
        };
        table
            .children
            .iter()
            .map(|row| {
                row.children
                    .iter()
                    .map(|cell| cell.children.text())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn test_empty_table_cells_keep_their_column() {
        assert_eq!(
            table_cells("<table><tr><td>1</td><td></td><td>3</td></tr></table>"),
            vec![vec!["1", "", "3"]]
        );
        assert_eq!(
            table_cells(
                "<table><tr><th>A</th><th> </th><th>C</th></tr><tr><td></td><td></td><td></td></tr><tr><td>x</td></tr></table>"
            ),
            vec![vec!["A", "", "C"], vec!["", "", ""], vec!["x"]]
        );
    }

    #[test]
    fn test_cells_after_a_spanning_table_cell_keep_their_column() {
        // A cell that goes on in the rows below it.
        assert_eq!(
            table_cells(
                "<table><tr><th>Team</th><th>Name</th><th>Age</th></tr>\
                 <tr><td rowspan=\"2\">A</td><td>Bob</td><td>30</td></tr>\
                 <tr><td>Eve</td><td>25</td></tr>\
                 <tr><td>B</td><td>Kim</td><td>41</td></tr></table>"
            ),
            vec![
                vec!["Team", "Name", "Age"],
                vec!["A", "Bob", "30"],
                vec!["", "Eve", "25"],
                vec!["B", "Kim", "41"],
            ]
        );
        // A heading over two columns.
        assert_eq!(
            table_cells(
                "<table><tr><th colspan=2>Name</th><th>Age</th></tr>\
                 <tr><td>Bob</td><td>Ray</td><td>30</td></tr></table>"
            ),
            vec![vec!["Name", "", "Age"], vec!["Bob", "Ray", "30"]]
        );
        // Both, and a span up to the end of its section.
        assert_eq!(
            table_cells(
                "<table><thead><tr><th rowspan=0 colspan=2>A</th><th>B</th></tr>\
                 <tr><th>C</th></tr></thead>\
                 <tbody><tr><td>1</td><td>2</td><td>3</td></tr></tbody></table>"
            ),
            vec![vec!["A", "", "B"], vec!["", "", "C"], vec!["1", "2", "3"]]
        );
        // A span that no row has cells under adds no empty column.
        assert_eq!(
            table_cells(
                "<table><tr><td colspan=100>All</td></tr>\
                 <tr><td colspan=3>1</td><td colspan=3>2</td></tr></table>"
            ),
            vec![vec!["All", ""], vec!["1", "2"]]
        );
        // The places a span covers at the end of a row.
        assert_eq!(
            table_cells(
                "<table><tr><th>Id</th><th colspan=2>Name</th></tr>\
                 <tr><td>1</td><td>Bob</td><td rowspan=2>Ray</td></tr>\
                 <tr><td>2</td><td>Kim</td></tr></table>"
            ),
            vec![
                vec!["Id", "Name", ""],
                vec!["1", "Bob", "Ray"],
                vec!["2", "Kim", ""],
            ]
        );
        // A covered row without cells of its own shows nothing, but counts.
        assert_eq!(
            table_cells(
                "<table><tr><td rowspan=2>A</td><td>B</td></tr><tr></tr>\
                 <tr><td>C</td><td>D</td></tr></table>"
            ),
            vec![vec!["A", "B"], vec!["C", "D"]]
        );
        // Of two cells that cover the same place, the one that ends last.
        assert_eq!(
            table_cells(
                "<table><tr><td>A</td><td rowspan=3>B</td><td>C</td></tr>\
                 <tr><td colspan=2 rowspan=1>D</td><td>E</td></tr>\
                 <tr><td>F</td><td>G</td></tr></table>"
            ),
            vec![vec!["A", "B", "C"], vec!["D", "", "E"], vec!["F", "", "G"]]
        );
    }

    /// A short source can't make a table of any size.
    #[test]
    fn test_empty_cells_of_spanning_table_cells_are_limited() {
        let cells = |row: &str| {
            let first = "<td rowspan=0>1</td>".repeat(500);
            let html = format!("<table><tr>{first}</tr>{}</table>", row.repeat(500));
            table_cells(&html).iter().map(Vec::len).sum::<usize>()
        };
        for row in ["<tr><td>1</td></tr>", "<tr><td colspan=1000>1</td></tr>"] {
            assert_eq!(cells(row), 500 + 500 + 501 * super::MAX_EMPTY_CELLS_PER_ROW);
        }
    }

    /// The text of the one paragraph `html` parses to.
    fn paragraph_text(html: &str) -> String {
        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph, got {:?}", document.blocks);
        };
        paragraph.text()
    }

    #[test]
    fn test_spaces_at_the_edges_of_inline_elements() {
        for (html, text) in [
            // The space may stand on either side of the tag.
            ("<p><b>Note: </b>read this</p>", "Note: read this"),
            ("<p>Hello<i> world</i></p>", "Hello world"),
            ("<p>Hello<b><i> big </i></b>world</p>", "Hello big world"),
            ("<b>one </b><i>two</i>", "one two"),
            ("<p>one <!-- c --> two</p>", "one two"),
            // Spaces that meet are one.
            ("<p><b>one </b> two</p>", "one two"),
            ("<p>one <b> two </b> <i> three</i></p>", "one two three"),
            // None is left at the edges of a line.
            ("<p> <b> one </b> </p>", "one"),
            ("<p><b>one </b><br><i> two</i></p>", "one\ntwo"),
            ("<b>one </b><div>two</div>", "one"),
        ] {
            assert_eq!(block_texts(html)[0].0, text, "{html}");
        }
    }

    /// The text of each paragraph and heading `html` parses to, with the
    /// alignment of the innermost root around it and the number of indented
    /// roots around it.
    fn block_texts(html: &str) -> Vec<(String, Option<TextAlign>, usize)> {
        fn walk(
            block: &BlockNode,
            align: Option<TextAlign>,
            depth: usize,
            out: &mut Vec<(String, Option<TextAlign>, usize)>,
        ) {
            match block {
                BlockNode::Root {
                    children,
                    align: inner,
                    indent,
                    ..
                } => {
                    for child in children {
                        walk(child, inner.or(align), depth + usize::from(*indent), out);
                    }
                }
                BlockNode::Paragraph(paragraph)
                | BlockNode::Heading {
                    children: paragraph,
                    ..
                } => out.push((paragraph.text(), align, depth)),
                _ => {}
            }
        }

        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        let mut out = vec![];
        for block in document.blocks.iter() {
            walk(block, None, 0, &mut out);
        }
        out
    }

    fn aligned_texts(html: &str) -> Vec<(String, Option<TextAlign>)> {
        block_texts(html)
            .into_iter()
            .map(|(text, align, _)| (text, align))
            .collect()
    }

    #[test]
    fn test_block_align_attribute() {
        let center = Some(TextAlign::Center);
        assert_eq!(
            aligned_texts(r#"<p align="center">Logo</p>"#),
            vec![("Logo".to_string(), center)]
        );
        assert_eq!(
            aligned_texts(r#"<h1 align="center">Title</h1><p>Body</p>"#),
            vec![("Title".to_string(), center), ("Body".to_string(), None)]
        );
        assert_eq!(
            aligned_texts(r#"<div align="RIGHT"><p>One</p><p>Two</p></div>"#),
            vec![
                ("One".to_string(), Some(TextAlign::Right)),
                ("Two".to_string(), Some(TextAlign::Right)),
            ]
        );
        assert_eq!(
            aligned_texts(r#"<p align="middle">Logo</p>"#),
            vec![("Logo".to_string(), center)]
        );
        // The text before the block is not part of it.
        assert_eq!(
            aligned_texts(r#"Before<p align="center">Inside</p>"#),
            vec![("Before".to_string(), None), ("Inside".to_string(), center)]
        );
        // A value browsers do not map to a text alignment is ignored.
        assert_eq!(
            aligned_texts(r#"<p align="justify">Text</p>"#),
            vec![("Text".to_string(), None)]
        );
    }

    #[test]
    fn test_hr_is_a_horizontal_rule() {
        for (html, markdown) in [
            ("<p>one</p><hr><p>two</p>", "one\n\n---\n\ntwo"),
            ("<div>one<hr/>two</div>", "one\n\n---\n\ntwo"),
        ] {
            let document = super::parse(html, &mut NodeContext::default()).unwrap();
            assert_eq!(document.to_markdown(), markdown, "{html}");
        }
    }

    #[test]
    fn test_dt_and_dd_are_blocks() {
        assert_eq!(
            aligned_texts("<dl><dt>Term</dt><dd>Its description</dd></dl>"),
            vec![
                ("Term".to_string(), None),
                ("Its description".to_string(), None),
            ]
        );
    }

    #[test]
    fn test_dd_is_indented() {
        let text = |text: &str, align, depth| (text.to_string(), align, depth);
        assert_eq!(
            block_texts("<dl><dt>Term</dt><dd>Its description</dd></dl>"),
            vec![text("Term", None, 0), text("Its description", None, 1)]
        );
        // The root of a lone `<dd>` is not compacted away.
        assert_eq!(block_texts("<dd>Alone</dd>"), vec![text("Alone", None, 1)]);
        assert_eq!(
            block_texts("<dl><dt>A</dt><dd>B<dl><dt>C</dt><dd>D</dd></dl></dd></dl>"),
            vec![
                text("A", None, 0),
                text("B", None, 1),
                text("C", None, 1),
                text("D", None, 2),
            ]
        );
        let center = Some(TextAlign::Center);
        assert_eq!(
            block_texts(r#"<div align="center"><dl><dt>T</dt><dd>D</dd></dl></div>"#),
            vec![text("T", center, 0), text("D", center, 1)]
        );
        assert_eq!(
            block_texts(r#"<dl><dd align="right">D</dd></dl>"#),
            vec![text("D", Some(TextAlign::Right), 1)]
        );
    }

    #[test]
    fn test_img_without_src_keeps_the_text_around_it() {
        // A browser draws nothing for an image without a source, and the
        // text on both sides stays.
        assert_eq!(paragraph_text("one<img>two"), "onetwo");
        assert_eq!(paragraph_text("one<img alt=\"x\">two"), "onetwo");
        assert_eq!(paragraph_text("<img>two"), "two");
        assert_eq!(paragraph_text("one<img>"), "one");
        assert_eq!(paragraph_text("one <img> two"), "one two");
    }

    #[test]
    fn test_images_stay_in_their_line() {
        for (html, markdown) in [
            (
                r#"<p><a href="x"><img src="a.png"></a> <img src="b.png"> text</p>"#,
                "[![](a.png)](x) ![](b.png) text",
            ),
            (
                r#"<blockquote>One <img src="a.png"> two</blockquote>"#,
                "> One ![](a.png) two",
            ),
            (
                r#"<ul><li><a href="x"><img src="a.png"></a></li></ul>"#,
                "- [![](a.png)](x)",
            ),
        ] {
            let document = super::parse(html, &mut NodeContext::default()).unwrap();
            assert_eq!(document.to_markdown(), markdown, "{html}");
        }
    }

    #[test]
    fn test_br_breaks_the_line_where_it_stands() {
        assert_eq!(paragraph_text("<p>one<br>two</p>"), "one\ntwo");
        assert_eq!(
            paragraph_text("one<br>two<br><br>three"),
            "one\ntwo\n\nthree"
        );
        assert_eq!(paragraph_text("<b>one<br>two</b>"), "one\ntwo");
        // The minifier trims the spaces around it.
        assert_eq!(paragraph_text("<p>one <br> two</p>"), "one\ntwo");
        // As in a browser, a break that ends a block adds no line.
        assert_eq!(paragraph_text("<p>one<br></p>"), "one");
        assert_eq!(paragraph_text("<p>one<br><br></p>"), "one\n");
        // Markdown parses inline HTML one tag at a time and needs the break.
        assert_eq!(paragraph_text("<br>"), "\n");
    }

    #[test]
    fn test_inline_content_of_a_blockquote_is_one_paragraph() {
        for (html, markdown) in [
            (
                "<blockquote>Stay <b>hungry</b>, stay foolish.</blockquote>",
                "> Stay **hungry**, stay foolish.",
            ),
            (
                "<blockquote>One <i>two</i><p>Three</p>Four <b>five</b></blockquote>",
                "> One *two*\n> \n> Three\n> \n> Four **five**",
            ),
            (
                "<blockquote>To <b>do</b>:<ul><li>Rest</li></ul></blockquote>",
                "> To **do**:\n> \n> - Rest",
            ),
            // Text in front of a list item does not run into it.
            (
                "<ul>Fresh <b>fruit</b><li>Apple</li><li>Pear</li></ul>",
                "- Fresh **fruit**\n- Apple\n- Pear",
            ),
        ] {
            let document = super::parse(html, &mut NodeContext::default()).unwrap();
            assert_eq!(document.to_markdown(), markdown, "{html}");
        }

        let mut cx = NodeContext::default();
        let document = super::parse("<blockquote>one<br>two</blockquote>", &mut cx).unwrap();
        let BlockNode::Blockquote { children, .. } = &document.blocks[0] else {
            panic!("expected one quote, got {:?}", document.blocks);
        };
        let texts: Vec<_> = children.iter().map(|child| child.text()).collect();
        assert_eq!(texts.concat().trim_end(), "one\ntwo");
        assert_eq!(children.len(), 1);
    }

    #[test]
    fn test_br_that_ends_inline_markup() {
        // Inside inline markup the break joins the text before it in one
        // run; at the end of the block it still adds no line.
        for tag in ["b", "span"] {
            assert_eq!(
                paragraph_text(&format!("<p><{tag}>one<br></{tag}></p>")),
                "one",
                "{tag}"
            );
            assert_eq!(
                paragraph_text(&format!("<p><{tag}>one<br><br></{tag}></p>")),
                "one\n",
                "{tag}"
            );
            assert_eq!(
                paragraph_text(&format!("<p><{tag}>one<br>two</{tag}></p>")),
                "one\ntwo",
                "{tag}"
            );
        }
        assert_eq!(paragraph_text("<p>one<b><br></b></p>"), "one");
        assert_eq!(paragraph_text("<p><b>one<br></b><br></p>"), "one\n");

        // The marks end with the text they kept.
        let mut cx = NodeContext::default();
        let document = super::parse("<p><b>one<br></b></p>", &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph, got {:?}", document.blocks);
        };
        let [node] = paragraph.children.as_slice() else {
            panic!("expected one node, got {:?}", paragraph.children);
        };
        assert!(
            node.marks.iter().all(|(range, _)| *range == (0..3)),
            "{:?}",
            node.marks
        );
        assert!(node.marks.iter().any(|(_, mark)| mark.bold));
    }

    #[test]
    fn test_table_footer_rows_are_kept() {
        let first_cells = |html: &str| {
            let mut cx = NodeContext::default();
            let document = super::parse(html, &mut cx).unwrap();
            let BlockNode::Table(table) = &document.blocks[0] else {
                panic!("expected one table, got {:?}", document.blocks);
            };
            table
                .children
                .iter()
                .map(|row| row.children[0].children.text())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            first_cells(
                "<table><thead><tr><th>Item</th></tr></thead><tbody><tr><td>Tea</td></tr></tbody><tfoot><tr><td>Total</td></tr></tfoot></table>"
            ),
            ["Item", "Tea", "Total"]
        );
        // HTML 4 put the footer before the body; it is still drawn last.
        assert_eq!(
            first_cells(
                "<table><thead><tr><th>Item</th></tr></thead><tfoot><tr><td>Total</td></tr></tfoot><tbody><tr><td>Tea</td></tr><tr><td>Milk</td></tr></tbody></table>"
            ),
            ["Item", "Tea", "Milk", "Total"]
        );
    }

    #[test]
    fn test_literal_trailing_line_feeds_are_preserved() {
        assert_eq!(paragraph_text("<textarea>one\n</textarea>"), "one\n");
    }

    #[test]
    fn test_trailing_breaks_at_text_block_boundaries() {
        for tag in ["p", "h1", "h6", "td", "th", "li"] {
            for (content, expected) in [
                ("one<br>", "one"),
                ("one<br><br>", "one\n"),
                ("<b>one<br></b>", "one"),
                ("<span>one<br><br></span>", "one\n"),
                ("one<br>two", "one\ntwo"),
                ("one<br><span></span>", "one"),
            ] {
                let html = match tag {
                    "td" | "th" => format!("<table><tr><{tag}>{content}</{tag}></tr></table>"),
                    "li" => format!("<ul><li>{content}</li></ul>"),
                    _ => format!("<{tag}>{content}</{tag}>"),
                };
                let mut cx = NodeContext::default();
                let document = super::parse(&html, &mut cx).unwrap();
                let paragraph = match &document.blocks[0] {
                    BlockNode::Paragraph(paragraph)
                    | BlockNode::Heading {
                        children: paragraph,
                        ..
                    } => paragraph,
                    BlockNode::Table(table) => &table.children[0].children[0].children,
                    BlockNode::List { children, .. } => {
                        let BlockNode::ListItem { children, .. } = &children[0] else {
                            panic!("expected list item: {html}");
                        };
                        let [BlockNode::Paragraph(paragraph)] = children.as_slice() else {
                            panic!("expected one paragraph: {html}");
                        };
                        paragraph
                    }
                    _ => panic!("expected text block: {html}"),
                };
                assert_eq!(paragraph.text(), expected, "{html}");
                for node in &paragraph.children {
                    assert!(
                        node.marks
                            .iter()
                            .all(|(range, _)| range.start < range.end
                                && range.end <= node.text.len()),
                        "mark outside text: {html}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_value_to_length() {
        assert_eq!(super::value_to_length("100px"), Some(px(100.).into()));
        assert_eq!(super::value_to_length("100%"), Some(relative(1.)));
        assert_eq!(super::value_to_length("56%"), Some(relative(0.56)));
        assert_eq!(super::value_to_length("240"), Some(px(240.).into()));
    }

    #[test]
    fn test_image_align() {
        use crate::text::node::VerticalAlign;
        let mut cx = NodeContext::default();
        for (align, expected) in [
            ("absmiddle", VerticalAlign::Middle),
            ("middle", VerticalAlign::Middle),
            ("TextTop", VerticalAlign::TextTop),
            ("top", VerticalAlign::Top),
            ("bottom", VerticalAlign::Baseline),
            ("absbottom", VerticalAlign::Bottom),
            ("left", VerticalAlign::Baseline),
        ] {
            let html =
                format!(r#"<p>Hi <img src="https://example.com/e.png" align="{align}"></p>"#);
            let document = super::parse(&html, &mut cx).unwrap();
            // The image may be wrapped in a root block; its debug output
            // names the alignment wherever it is.
            let debug = format!("{:?}", document.blocks);
            assert!(
                debug.contains(&format!("vertical_align: {expected:?},")),
                "align={align}: {debug}"
            );
        }
    }

    #[test]
    fn test_image() {
        let html = r#"<img src="https://example.com/image.png" alt="Example" width="100" height="200" title="Example Image" />"#;
        let mut cx = NodeContext::default();
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(
            node,
            ParsedDocument {
                source: html.to_string().into(),
                footnotes: None,
                blocks: Arc::new(vec![BlockNode::Paragraph(Paragraph {
                    span: None,
                    children: vec![InlineNode::image(ImageNode {
                        url: "https://example.com/image.png".to_string().into(),
                        alt: Some("Example".to_string().into()),
                        width: Some(px(100.).into()),
                        height: Some(px(200.).into()),
                        title: Some("Example Image".to_string().into()),
                        ..Default::default()
                    })],
                    ..Default::default()
                })])
            }
        );

        let html = r#"<img src="https://example.com/image.png" alt="Example" style="width: 80%" title="Example Image" />"#;
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(
            node,
            ParsedDocument {
                source: html.to_string().into(),
                footnotes: None,
                blocks: Arc::new(vec![BlockNode::Paragraph(Paragraph {
                    span: None,
                    children: vec![InlineNode::image(ImageNode {
                        url: "https://example.com/image.png".to_string().into(),
                        alt: Some("Example".to_string().into()),
                        width: Some(relative(0.8)),
                        height: None,
                        title: Some("Example Image".to_string().into()),
                        ..Default::default()
                    })],
                    ..Default::default()
                })])
            }
        );
    }

    fn script_runs(paragraph: &Paragraph, script: TextScript) -> Vec<String> {
        paragraph
            .children
            .iter()
            .flat_map(|node| {
                node.marks
                    .iter()
                    .filter(|(_, mark)| mark.script == Some(script))
                    .map(|(range, _)| node.text[range.clone()].to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn html_superscript_marks_the_digit() {
        let html = "mc<sup>2</sup>";
        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        assert_eq!(document.text().trim_end_matches('\n'), "mc2");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph");
        };
        assert_eq!(script_runs(paragraph, TextScript::Super), ["2"]);
    }

    #[test]
    fn html_subscript_marks_the_digit() {
        let html = "H<sub>2</sub>O";
        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        assert_eq!(document.text().trim_end_matches('\n'), "H2O");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph");
        };
        assert_eq!(script_runs(paragraph, TextScript::Sub), ["2"]);
    }

    #[test]
    fn html_superscript_inside_strong_stays_bold() {
        let html = "<strong>x<sup>2</sup></strong>";
        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph");
        };
        let node = &paragraph.children[0];
        let bold_at = |ch| {
            let ix = node.text.find(ch).expect(ch);
            node.marks
                .iter()
                .any(|(range, mark)| mark.bold && range.contains(&ix))
        };
        assert!(bold_at("x") && bold_at("2"), "superscript digit stays bold");
        assert_eq!(script_runs(paragraph, TextScript::Super), ["2"]);
    }

    #[test]
    fn html_nested_subscript_wins_over_superscript() {
        let html = "<sup><sub>x</sub></sup>";
        let mut cx = NodeContext::default();
        let document = super::parse(html, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph");
        };
        assert_eq!(script_runs(paragraph, TextScript::Sub), ["x"]);
        assert!(script_runs(paragraph, TextScript::Super).is_empty());
    }

    /// Paragraphs, lists and line `<div>`s in a table cell, a heading or a
    /// `<pre>` each keep a line of their own, as a browser draws them.
    #[test]
    fn blocks_inside_a_table_cell_keep_their_own_lines() {
        fn cell_text(html: &str) -> String {
            let html = format!("<table><tr><td>{html}</td></tr></table>");
            let document = super::parse(&html, &mut NodeContext::default()).unwrap();
            let BlockNode::Table(table) = &document.blocks[0] else {
                panic!("expected a table, got {:?}", document.blocks);
            };
            table.children[0].children[0].children.text()
        }

        for (html, text) in [
            ("<p>One</p><p>Two</p>", "One\nTwo"),
            ("<p>One</p>\n  <p>Two</p>\n", "One\nTwo"),
            ("Before<p>One</p>after", "Before\nOne\nafter"),
            ("<ul><li>A</li><li><b>B</b></li></ul>", "A\nB"),
            ("<div><div>A</div><div>B</div></div>C", "A\nB\nC"),
            ("<div>A<br></div><div>B</div>", "A\nB"),
            ("<p>One</p><p></p>", "One"),
            ("<pre>a</pre><pre>b</pre>", "a\nb"),
            ("<center>a</center><center>b</center>", "a\nb"),
            (
                "<table><tr><td>a</td></tr><tr><td>b</td></tr></table>",
                "a\nb",
            ),
            ("One<span><div>Two</div></span>Three", "One\nTwo\nThree"),
            ("<b>One<div>Two</div>Three</b>", "One\nTwo\nThree"),
            ("One <b>two</b> three", "One two three"),
        ] {
            assert_eq!(cell_text(html), text, "{html}");
        }

        let html = "<pre><div>let a = 1;</div><div>let b = 2;</div></pre>";
        let document = super::parse(html, &mut NodeContext::default()).unwrap();
        assert_eq!(document.to_markdown(), "```\nlet a = 1;\nlet b = 2;\n```");
        for (html, text) in [
            ("<pre><div>a</div>\n<div>b</div></pre>", "a\n\nb"),
            ("<pre>a\n<div>b</div>c</pre>", "a\nb\nc"),
        ] {
            let doc = super::parse(html, &mut NodeContext::default()).unwrap();
            assert_eq!(doc.to_markdown(), format!("```\n{text}\n```"), "{html}");
        }
    }
}
