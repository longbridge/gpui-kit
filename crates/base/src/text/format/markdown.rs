use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use gpui::{SharedString, TextAlign};
use markdown::{
    ParseOptions,
    mdast::{self, Node},
    unist::{Point, Position},
};

use crate::text::{
    document::ParsedDocument,
    markdown_ext::MarkdownParseContext,
    node::{
        self, BlockNode, CodeBlock, ImageNode, InlineNode, LinkMark, NodeContext, Paragraph,
        SourceSegment, Span, Table, TableRow, TextMark,
    },
};

/// The most levels Markdown may nest, counting every node of the syntax tree,
/// the text included, and every pair of inline HTML tags. A quote is one level
/// and a list two, itself and its item, so 30 quotes or 15 lists fit.
///
/// Converting the tree, laying the blocks out and dropping either recurses
/// once per level, and overflowing the stack aborts the process, so the bound
/// has to hold before the first of those walks.
///
/// Sized so an unoptimized build parses and draws every kind of nesting
/// measured on a 1 MiB stack, the main thread's on Windows. The costliest,
/// emphasis, takes about 790 KiB in a window with nothing else in it.
pub(crate) const MAX_NESTING_DEPTH: usize = 32;

/// Run the `markdown` parser, catching a panic inside it.
///
/// `markdown` 1.0.0 panics on some inputs (wooorm/markdown-rs#275), and the
/// text being parsed often comes from outside the app, so the panic must not
/// take the app down. Nothing the parser holds outlives the call. Returns
/// `None` when the parser panicked. The tree may nest without bound: pass each
/// of its blocks to [`flatten_too_deep_block`] before anything recurses into it.
fn to_mdast(source: &str, options: &ParseOptions) -> Option<Result<Node, SharedString>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        markdown::to_mdast(source, options)
    }))
    .ok()
    .map(|result| result.map_err(|e| SharedString::from(e.to_string())))
}

/// Replaces `block`, at the top of a document, with its source as plain text
/// when it nests deeper than [`MAX_NESTING_DEPTH`]. Returns whether it may hold
/// inline math.
fn flatten_too_deep_block(block: &mut Node, source: &str) -> bool {
    if let Some(has_math) = scan_shallow_block(block) {
        return has_math;
    }
    if !nests_too_deep(block) {
        return true;
    }
    if cfg!(debug_assertions) {
        tracing::warn!("a block nests more than {MAX_NESTING_DEPTH} levels, shown as text");
    }
    let mut text = plain_text("");
    // The parser gives every block its position.
    if let Some(position) = block.position()
        && let Some(literal) = source.get(position.start.offset..position.end.offset)
    {
        text = plain_text(literal);
        shift_positions(std::slice::from_mut(&mut text), &position.start);
    }
    drop_tree(std::mem::replace(block, text));
    false
}

/// Whether `block` holds inline math, or `None` when it may nest deeper than
/// [`MAX_NESTING_DEPTH`]. Every parse walks all its blocks here, so this only
/// counts closing HTML tags, each of which ends at most one pair around the
/// siblings before it, and leaves pairing them to [`nests_too_deep`]. Only a
/// pair with no tag inside, as in `<kbd>A</kbd> <kbd>B</kbd>`, is taken back:
/// its closing tag can't end a pair that opened earlier.
///
/// Recurses at most [`MAX_NESTING_DEPTH`] times.
fn scan_shallow_block(block: &Node) -> Option<bool> {
    fn scan(nodes: &[Node], mut depth: usize) -> Option<bool> {
        if depth > MAX_NESTING_DEPTH {
            return None;
        }
        let mut has_math = false;
        // The closing tag after this node, when no other tag is in between.
        let mut next_close = None;
        for node in nodes.iter().rev() {
            match node {
                Node::Text(_) => {}
                Node::InlineMath(_) => has_math = true,
                Node::Html(html) => {
                    let tag = html.value.trim();
                    if let Some(close) = tag.strip_prefix("</") {
                        next_close = close.strip_suffix('>');
                        depth += 1;
                        if depth > MAX_NESTING_DEPTH {
                            return None;
                        }
                    } else if let Some(name) = next_close.take()
                        && let Some(open) = tag.strip_prefix('<')
                        && let Some(rest) = open.strip_prefix(name)
                        && rest.starts_with(['>', ' '])
                        && rest.ends_with('>')
                        && !rest.ends_with("/>")
                    {
                        depth -= 1;
                    }
                }
                _ => match node.children().map(Vec::as_slice) {
                    None | Some([]) => {}
                    // Only text, as in most paragraphs: not worth a call.
                    Some([Node::Text(_)]) if depth < MAX_NESTING_DEPTH => {}
                    Some(children) => has_math |= scan(children, depth + 1)?,
                },
            }
        }
        Some(has_math)
    }
    // A block without children, such as code, nests nothing.
    block.children().map_or(Some(false), |nodes| scan(nodes, 2))
}

/// Whether `block`, at the top of a document, nests deeper than
/// [`MAX_NESTING_DEPTH`], found without recursing. Groups inline HTML tags as
/// the conversion does, which recurses into each pair although its tags are
/// siblings in the tree.
fn nests_too_deep(block: &Node) -> bool {
    let mut pending = vec![(std::slice::from_ref(block), 1)];
    while let Some((nodes, depth)) = pending.pop() {
        if depth > MAX_NESTING_DEPTH {
            return true;
        }
        for group in inline_groups(nodes) {
            let children = match group {
                InlineGroup::Node(node) => node.children().map(Vec::as_slice),
                InlineGroup::Marked(_, nodes) | InlineGroup::Quoted(_, nodes, _) => Some(nodes),
            };
            if let Some(children) = children.filter(|children| !children.is_empty()) {
                pending.push((children, depth + 1));
            }
        }
    }
    false
}

/// Drops `root` without recursing, unlike its own drop.
fn drop_tree(root: Node) {
    let mut pending = vec![root];
    while let Some(mut node) = pending.pop() {
        if let Some(children) = node.children_mut() {
            pending.append(children);
        }
    }
}

/// A paragraph that shows `source` as plain text, keeping its line breaks, for
/// a source the parser can't handle or a block nested too deep.
fn plain_text(source: &str) -> Node {
    let mut children = Vec::new();
    let mut offset = 0;
    for (index, line) in source.split('\n').enumerate() {
        let row = index + 1;
        if index > 0 {
            children.push(Node::Break(mdast::Break {
                position: Some(markdown::unist::Position::new(
                    row - 1,
                    0,
                    offset - 1,
                    row,
                    1,
                    offset,
                )),
            }));
        }
        let end = offset + line.len();
        if !line.is_empty() {
            children.push(Node::Text(mdast::Text {
                value: line.to_string(),
                position: Some(markdown::unist::Position::new(
                    row,
                    1,
                    offset,
                    row,
                    line.chars().count() + 1,
                    end,
                )),
            }));
        }
        offset = end + 1;
    }
    Node::Paragraph(mdast::Paragraph {
        children,
        position: Some(markdown::unist::Position::new(1, 1, 0, 1, 1, source.len())),
    })
}

/// Parse Markdown into a tree of nodes.
pub(crate) fn parse(source: &str, cx: &mut NodeContext) -> Result<ParsedDocument, SharedString> {
    let options = cx.markdown_extensions.parse_options();
    let mut root = match to_mdast(source, &options) {
        Some(result) => result?,
        None => Node::Root(mdast::Root {
            children: vec![plain_text(source)],
            position: None,
        }),
    };
    let mut prose = options;
    prose.constructs.math_text = false;
    prose.constructs.math_flow = false;
    // Every block first: the math goes to plugins, and one that panics drops
    // them all.
    if let Some(blocks) = root.children_mut() {
        let mut labels = Labels::default();
        let mut with_math = Vec::new();
        for (ix, block) in blocks.iter_mut().enumerate() {
            if flatten_too_deep_block(block, source) {
                with_math.push(ix);
            }
        }
        if !with_math.is_empty() && source.contains("]:") {
            let mut initials = 0;
            with_math
                .iter()
                .for_each(|&ix| collect_initials(&blocks[ix], source, &mut initials));
            if initials != 0 {
                blocks
                    .iter()
                    .for_each(|block| labels.collect(block, initials));
            }
        }
        for ix in with_math {
            if let Some(children) = blocks[ix].children_mut()
                && flatten_unclaimed_math(children, source, &labels, &prose, cx)
            {
                // The markup inside the math now nests in what is around it.
                flatten_too_deep_block(&mut blocks[ix], source);
            }
        }
    }
    Ok(ast_to_document(source, root, cx))
}

/// Adds to `initials` what the labels in the inline math in `node` can start
/// with: a bit for an ASCII character, all bits for any other.
fn collect_initials(node: &Node, source: &str, initials: &mut u128) {
    if let Node::InlineMath(math) = node {
        if !math.value.contains('[') {
            return;
        }
        // Not the value, which lacks the escapes of a table cell.
        let literal = node
            .position()
            .and_then(|position| source.get(position.start.offset..position.end.offset))
            .unwrap_or_default();
        for (ix, _) in literal.match_indices('[') {
            let label = literal[ix + 1..].trim_start_matches(LABEL_SPACE);
            *initials |= match label.bytes().next() {
                Some(byte) if byte.is_ascii() => 1 << byte.to_ascii_lowercase(),
                Some(_) => u128::MAX,
                None => 0,
            };
        }
    }
    for child in node.children().into_iter().flatten() {
        collect_initials(child, source, initials);
    }
}

/// The identifiers of what a document defines.
#[derive(Default)]
struct Labels {
    links: HashSet<String>,
    footnotes: HashSet<String>,
}

/// What a label in brackets refers to.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Link,
    Footnote,
}

impl Labels {
    /// Adds what `node` defines and that starts with one of `initials`. There
    /// can be many definitions that no math refers to.
    fn collect(&mut self, node: &Node, initials: u128) {
        let is_wanted =
            |byte: u8| !byte.is_ascii() || initials & (1 << byte.to_ascii_lowercase()) != 0;
        match node {
            Node::Definition(definition) => {
                if definition.identifier.bytes().next().is_some_and(is_wanted) {
                    self.links.insert(definition.identifier.clone());
                }
            }
            Node::FootnoteDefinition(definition) => {
                if is_wanted(b'^') {
                    self.footnotes.insert(definition.identifier.clone());
                }
            }
            // These hold no blocks.
            Node::Paragraph(_) | Node::Heading(_) | Node::Table(_) => return,
            _ => {}
        }
        for child in node.children().into_iter().flatten() {
            self.collect(child, initials);
        }
    }

    fn is_empty(&self) -> bool {
        self.links.is_empty() && self.footnotes.is_empty()
    }

    fn target(&self, label: &str) -> Option<Target> {
        let Some(footnote) = label.strip_prefix('^') else {
            return self
                .links
                .contains(&identifier(label))
                .then_some(Target::Link);
        };
        let footnote = identifier(footnote);
        if self.footnotes.contains(&footnote) {
            return Some(Target::Footnote);
        }
        self.links
            .contains(&format!("^{footnote}"))
            .then_some(Target::Link)
    }
}

/// The white space that does not count around a label.
const LABEL_SPACE: [char; 4] = [' ', '\t', '\n', '\r'];

/// The identifier that the parser gives a node with `label`. Like the parser,
/// it leaves out the first space of a label that doesn't start with one.
fn identifier(label: &str) -> String {
    if label.bytes().all(|byte| byte.is_ascii_graphic()) {
        return label.to_ascii_lowercase();
    }
    let mut identifier = String::with_capacity(label.len());
    let mut is_first_space = !label.starts_with(LABEL_SPACE);
    for word in label.split(LABEL_SPACE).filter(|word| !word.is_empty()) {
        if !identifier.is_empty() && !std::mem::take(&mut is_first_space) {
            identifier.push(' ');
        }
        identifier.push_str(word);
    }
    identifier.to_lowercase().to_uppercase().to_lowercase()
}

/// A reference in text that is read without the definitions.
struct Reference<'a> {
    /// Where all of it is in the text.
    range: Range<usize>,
    /// What the link shows, for a full reference, `[text][label]`.
    text: Option<&'a str>,
    /// Starts with a `^` for a footnote.
    label: &'a str,
}

/// The references in `literal` to `labels`, or `None` when it takes the parser
/// to tell them from what is around them or what they hold.
fn plain_references<'a>(literal: &'a str, labels: &Labels) -> Option<Vec<Reference<'a>>> {
    // The parser counts a tab as more than one column, and ends a line at a
    // carriage return.
    if literal.contains('\t') || literal.contains('\r') {
        return None;
    }
    let bytes = literal.as_bytes();
    let bracketed = |open: usize| {
        let text = &literal[open + 1..];
        let text = &text[..text.find(']')?];
        (!text.is_empty() && !text.contains('[')).then_some(text)
    };
    // None of these ends a link early or makes something else of it.
    let is_plain = |text: &str, is_label: bool| {
        text.bytes().all(|byte| match byte {
            b' ' => !is_label,
            b'.' | b',' | b'-' | b'^' | b'$' | b'%' | b'/' | b'+' | b'#' | b'\'' => true,
            _ => byte.is_ascii_alphanumeric() || !is_label && !byte.is_ascii(),
        }) && !may_hold_address(text)
    };
    let mut references = Vec::new();
    let mut ix = 0;
    while let Some(open) = literal[ix..].find('[').map(|open| ix + open) {
        if literal[ix..open].contains(']') {
            return None;
        }
        let text = bracketed(open)?;
        let mut end = open + text.len() + 2;
        let (text, label) = match bytes.get(end) {
            Some(b'(') => return None,
            Some(b'[') => {
                let label = bracketed(end)?;
                end += label.len() + 2;
                if !is_plain(text, false)
                    || text.starts_with('^')
                    || label.starts_with('^')
                    || labels.target(label).is_none()
                    || matches!(bytes.get(end), Some(b'(' | b'['))
                {
                    return None;
                }
                (Some(text), label)
            }
            _ => (None, text),
        };
        let target = match text {
            Some(_) => Some(Target::Link),
            None => labels.target(label),
        };
        if let Some(target) = target {
            let is_escaped = open > 0 && matches!(bytes[open - 1], b'\\' | b'!');
            let is_footnote = label.starts_with('^');
            if is_escaped || !is_plain(label, true) || is_footnote != (target == Target::Footnote) {
                return None;
            }
            references.push(Reference {
                range: open..end,
                text,
                label,
            });
        }
        ix = end;
    }
    (!literal[ix..].contains(']')).then_some(references)
}

/// Whether the parser may find a web or mail address in `text`.
fn may_hold_address(text: &str) -> bool {
    text.contains("://")
        || text.contains('@')
        || text.contains('.')
            && text
                .as_bytes()
                .windows(3)
                .any(|bytes| bytes.eq_ignore_ascii_case(b"www"))
}

/// Whether brackets are the only markup in `literal`, which is one line.
fn holds_only_brackets(literal: &str) -> bool {
    !literal.bytes().any(|byte| {
        matches!(
            byte,
            b'<' | b'*' | b'_' | b'`' | b'~' | b'\\' | b'&' | b'{' | b'\n' | b'\r'
        )
    }) && !may_hold_address(literal)
}

/// Puts `references`, which are in `literal`, in the place of the text that
/// `nodes`, parsed from it, have there. One that is not in any text, but in
/// code for example, is skipped. Returns `false` when a text is not as it is in
/// `literal`, or `nodes`, which may nest without bound, nest deeper than
/// `depth` levels.
fn splice_references(
    nodes: &mut Vec<Node>,
    literal: &str,
    references: &mut &[Reference],
    depth: usize,
) -> bool {
    if depth == 0 {
        return false;
    }
    let mut ix = 0;
    while ix < nodes.len() {
        match &mut nodes[ix] {
            Node::Text(text) => {
                let Some(position) = text.position.as_ref() else {
                    return false;
                };
                let range = position.start.offset..position.end.offset;
                while let [first, rest @ ..] = references
                    && first.range.start < range.start
                {
                    if first.range.end > range.start {
                        return false;
                    }
                    *references = rest;
                }
                let count = references
                    .iter()
                    .take_while(|reference| reference.range.start < range.end)
                    .count();
                if count > 0 {
                    let (own, rest) = references.split_at(count);
                    *references = rest;
                    if own[count - 1].range.end > range.end
                        || literal.get(range) != Some(text.value.as_str())
                    {
                        return false;
                    }
                    let children = split_at_references(position, literal, own);
                    let count = children.len();
                    nodes.splice(ix..=ix, children);
                    ix += count;
                    continue;
                }
            }
            // No link in a link.
            Node::Link(_) => {}
            node => {
                if let Some(children) = node.children_mut()
                    && !splice_references(children, literal, references, depth - 1)
                {
                    return false;
                }
            }
        }
        ix += 1;
    }
    true
}

/// The nodes for the text at `position` in `literal`, which has `references`.
fn split_at_references(position: &Position, literal: &str, references: &[Reference]) -> Vec<Node> {
    let mut nodes = Vec::with_capacity(references.len() * 2 + 1);
    let mut at = position.start.clone();
    let mut advance = |to: usize| {
        let start = at.clone();
        for byte in literal[at.offset..to].bytes() {
            at.column += 1;
            if byte == b'\n' {
                at.line += 1;
                at.column = 1;
            }
        }
        at.offset = to;
        Position {
            start,
            end: at.clone(),
        }
    };
    let text = |position: Position| {
        Node::Text(mdast::Text {
            value: literal[position.start.offset..position.end.offset].to_string(),
            position: Some(position),
        })
    };
    let mut end = position.start.offset;
    for reference in references {
        if reference.range.start > end {
            nodes.push(text(advance(reference.range.start)));
        }
        end = reference.range.end;
        if let Some(label) = reference.label.strip_prefix('^') {
            nodes.push(Node::FootnoteReference(mdast::FootnoteReference {
                position: Some(advance(end)),
                identifier: label.to_ascii_lowercase(),
                label: Some(label.to_string()),
            }));
            continue;
        }
        let open = advance(reference.range.start + 1);
        let shown = reference.text.unwrap_or(reference.label);
        let shown = text(advance(open.end.offset + shown.len()));
        nodes.push(Node::LinkReference(mdast::LinkReference {
            children: vec![shown],
            position: Some(Position {
                start: open.start,
                end: advance(end).end,
            }),
            reference_kind: match reference.text {
                Some(_) => mdast::ReferenceKind::Full,
                None => mdast::ReferenceKind::Shortcut,
            },
            identifier: reference.label.to_ascii_lowercase(),
            label: Some(reference.label.to_string()),
        }));
    }
    if position.end.offset > end {
        nodes.push(text(advance(position.end.offset)));
    }
    nodes
}

/// A definition with no content for each label in `literal` that is one of
/// `labels`: a reference only parses as one where its label is defined. Only
/// those, since there can be as many definitions as there is math.
fn definitions_for(literal: &str, labels: &Labels) -> String {
    let mut definitions = String::new();
    let mut start = None;
    let mut escaped = false;
    for (ix, byte) in literal.bytes().enumerate() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'[' => start = Some(ix + 1),
            b']' => {
                let Some(start) = start.take() else {
                    continue;
                };
                let label = &literal[start..ix];
                let label = match (labels.target(label), label.strip_prefix('^')) {
                    (None, _) => continue,
                    // Without a space it defines a footnote, and the first
                    // space doesn't count.
                    (Some(Target::Link), Some(label)) => format!("^ {}", identifier(label)),
                    (Some(Target::Link), None) => label.to_string(),
                    // With a space it doesn't define a footnote.
                    (Some(Target::Footnote), _) => label.replace(LABEL_SPACE, ""),
                };
                definitions.push_str(&format!("\n\n[{label}]: x"));
            }
            _ => {}
        }
    }
    definitions
}

/// Math parsing is on by default, so prose that merely contains two dollar
/// signs ("$5 and $10") parses as an inline math node. When no plugin claims
/// such a node, the text between the dollars must stay ordinary Markdown:
/// emphasis, inline HTML and links inside it render as they would anywhere
/// else, and inline HTML tags may pair with tags outside the span. Re-parse
/// the node's source without the math constructs and, when it holds any
/// markup, splice the result into its parent with positions shifted back into
/// the document. Plain prose keeps the literal node, whose atomic source
/// mapping the selection tests rely on. Returns whether it spliced anything.
fn flatten_unclaimed_math(
    children: &mut Vec<Node>,
    source: &str,
    labels: &Labels,
    options: &ParseOptions,
    cx: &NodeContext,
) -> bool {
    let mut spliced = false;
    let mut ix = 0;
    while ix < children.len() {
        let prose = match &children[ix] {
            Node::InlineMath(_) => {
                let parse_cx = MarkdownParseContext::new(source, cx.offset);
                if cx
                    .markdown_extensions
                    .parse_inline(&children[ix], &parse_cx)
                    .is_some()
                {
                    None
                } else {
                    reparse_as_prose(&children[ix], source, labels, options)
                }
            }
            _ => None,
        };
        if let Some(prose) = prose {
            let count = prose.len();
            children.splice(ix..=ix, prose);
            ix += count;
            spliced = true;
            continue;
        }
        if let Some(children) = children[ix].children_mut()
            && !children.is_empty()
        {
            spliced |= flatten_unclaimed_math(children, source, labels, options, cx);
        }
        ix += 1;
    }
    spliced
}

fn reparse_as_prose(
    node: &Node,
    source: &str,
    labels: &Labels,
    options: &ParseOptions,
) -> Option<Vec<Node>> {
    let position = node.position()?.clone();
    let literal = source.get(position.start.offset..position.end.offset)?;
    if !may_hold_inline_markup(literal) {
        return None;
    }
    let mut blocks = Vec::new();
    if labels.is_empty() || !literal.contains('[') {
        blocks = to_prose(literal, options)?;
    } else if let Some(references) = plain_references(literal, labels) {
        // Parsing costs more the more is defined, and most references can be
        // read without it.
        if !holds_only_brackets(literal) {
            blocks = to_prose(literal, options)?;
        } else if references.is_empty() {
            return None;
        } else {
            let position = Position::new(1, 1, 0, 1, 1 + literal.len(), literal.len());
            blocks.push(Node::Paragraph(mdast::Paragraph {
                children: vec![Node::Text(mdast::Text {
                    value: literal.to_string(),
                    position: Some(position.clone()),
                })],
                position: Some(position),
            }));
        }
        if let [Node::Paragraph(paragraph)] = blocks.as_mut_slice()
            && !splice_references(
                &mut paragraph.children,
                literal,
                &mut references.as_slice(),
                MAX_NESTING_DEPTH,
            )
        {
            blocks.drain(..).for_each(drop_tree);
        }
    }
    if blocks.is_empty() {
        let definitions = definitions_for(literal, labels);
        blocks = to_prose(&format!("{literal}{definitions}"), options)?;
        blocks.retain(|block| {
            block
                .position()
                .is_some_and(|position| position.start.offset < literal.len())
        });
    }
    // Most math holds no markup, and has no nesting to check.
    if let [Node::Paragraph(paragraph)] = blocks.as_slice()
        && paragraph
            .children
            .iter()
            .all(|child| matches!(child, Node::Text(_)))
    {
        return None;
    }
    // Every level but one takes a byte, so shorter math can't nest too deep.
    if literal.len() >= MAX_NESTING_DEPTH {
        for block in &mut blocks {
            flatten_too_deep_block(block, literal);
        }
    }
    let [Node::Paragraph(paragraph)] = blocks.as_mut_slice() else {
        return None;
    };
    let mut children = std::mem::take(&mut paragraph.children);
    shift_positions(&mut children, &position.start);
    Some(children)
}

fn to_prose(source: &str, options: &ParseOptions) -> Option<Vec<Node>> {
    match to_mdast(source, options) {
        Some(Ok(Node::Root(root))) => Some(root.children),
        _ => None,
    }
}

/// A cheap gate before re-parsing: every inline construct starts with one of
/// these bytes (tags, emphasis, code, links, images, escapes, entities,
/// strikethrough) or is a GFM autolink literal.
fn may_hold_inline_markup(literal: &str) -> bool {
    let mut may_be_link = false;
    for byte in literal.bytes() {
        match byte {
            b'<' | b'*' | b'_' | b'[' | b'`' | b'~' | b'\\' | b'!' | b'&' => return true,
            b':' | b'w' => may_be_link = true,
            _ => {}
        }
    }
    may_be_link && (literal.contains("://") || literal.contains("www."))
}

fn shift_positions(nodes: &mut [Node], origin: &Point) {
    for node in nodes {
        if let Some(position) = node.position_mut() {
            for point in [&mut position.start, &mut position.end] {
                let first_line = point.line == 1;
                point.offset += origin.offset;
                point.line += origin.line - 1;
                if first_line {
                    point.column += origin.column - 1;
                }
            }
        }
        if let Some(children) = node.children_mut()
            && !children.is_empty()
        {
            shift_positions(children, origin);
        }
    }
}

enum InlineGroup<'a> {
    Node(&'a Node),
    Marked(TextMark, &'a [Node]),
    /// A `<q>`: its children between the open and close tag nodes, drawn in
    /// quotation marks.
    Quoted(&'a Node, &'a [Node], &'a Node),
}

/// CommonMark hands each raw inline tag over as its own `Html` node, so
/// `<strong>x</strong>` arrives as three siblings and the tags alone carry no
/// text. Pair the formatting tags this renderer knows with their closing tag
/// among the siblings and treat what lies between as a marked run, the same
/// way `**x**` is handled.
fn inline_groups(children: &[Node]) -> impl Iterator<Item = InlineGroup<'_>> {
    let mut ix = 0;
    std::iter::from_fn(move || {
        let node = children.get(ix)?;
        let open = ix;
        ix += 1;
        if let Some((false, name, attrs)) = inline_html_tag(node) {
            if name == "q" {
                if let Some(close) = matching_close_tag(children, open, &name) {
                    ix = close + 1;
                    return Some(InlineGroup::Quoted(
                        node,
                        &children[open + 1..close],
                        &children[close],
                    ));
                }
            } else if let Some(mark) = inline_html_mark(&name, attrs)
                && let Some(close) = matching_close_tag(children, open, &name)
            {
                ix = close + 1;
                return Some(InlineGroup::Marked(mark, &children[open + 1..close]));
            }
        }
        Some(InlineGroup::Node(node))
    })
}

thread_local! {
    static QUOTE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Draws a `<q>` in quotation marks, as a browser does with `open-quote` and
/// `close-quote`: double marks outside, single ones for a `<q>` inside
/// another. Each mark maps back to its tag in the source.
fn parse_quoted(
    source: &str,
    paragraph: &mut Paragraph,
    open: &Node,
    children: &[Node],
    close: &Node,
    cx: &mut NodeContext,
) -> String {
    let depth = QUOTE_DEPTH.with(|d| d.get());
    let (open_mark, close_mark) = super::html::quote_marks(depth);
    let mut text = String::from(open_mark);
    paragraph.push(mapped_inline(source, open_mark, open, cx));
    QUOTE_DEPTH.with(|d| d.set(depth + 1));
    for group in inline_groups(children) {
        text.push_str(&match group {
            InlineGroup::Node(child) => parse_paragraph(source, paragraph, child, cx),
            InlineGroup::Marked(mark, nodes) => {
                merge_children_with_mark(source, paragraph, nodes, mark, cx)
            }
            InlineGroup::Quoted(open, nodes, close) => {
                parse_quoted(source, paragraph, open, nodes, close, cx)
            }
        });
    }
    QUOTE_DEPTH.with(|d| d.set(depth));
    paragraph.push(mapped_inline(source, close_mark, close, cx));
    text.push_str(close_mark);
    text
}

fn inline_html_tag(node: &Node) -> Option<(bool, Cow<'_, str>, &str)> {
    let Node::Html(html) = node else {
        return None;
    };
    let inner = html.value.trim().strip_prefix('<')?.strip_suffix('>')?;
    if inner.ends_with('/') {
        return None;
    }
    let (closing, rest) = match inner.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, inner),
    };
    let name_len = rest.chars().take_while(char::is_ascii_alphanumeric).count();
    let mut name = Cow::Borrowed(&rest[..name_len]);
    if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        name.to_mut().make_ascii_lowercase();
    }
    let attrs = rest[name_len..].trim();
    (!name.is_empty()).then_some((closing, name, attrs))
}

fn inline_html_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attrs;
    while !rest.is_empty() {
        rest = rest.trim_start();
        let key_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '/' | '>'))
            .unwrap_or(rest.len());
        if key_len == 0 {
            break;
        }
        let key = &rest[..key_len];
        rest = rest[key_len..].trim_start();
        let value = if let Some(after_eq) = rest.strip_prefix('=') {
            rest = after_eq.trim_start();
            if let Some(quote) = rest
                .as_bytes()
                .first()
                .copied()
                .filter(|b| *b == b'"' || *b == b'\'')
            {
                rest = &rest[1..];
                let end = rest.find(quote as char)?;
                let value = &rest[..end];
                rest = &rest[end + 1..];
                value
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let value = &rest[..end];
                rest = &rest[end..];
                value
            }
        } else {
            ""
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

fn inline_html_mark(name: &str, attrs: &str) -> Option<TextMark> {
    Some(match name {
        "strong" | "b" => TextMark::default().bold(),
        "em" | "i" => TextMark::default().italic(),
        "u" | "ins" => TextMark::default().underline(),
        "var" => TextMark::default().italic(),
        "code" | "kbd" | "samp" | "tt" => TextMark::default().code(),
        "a" => {
            let href = inline_html_attr(attrs, "href").filter(|href| !href.is_empty())?;
            TextMark::default().link(LinkMark {
                url: decode_entities(href).into(),
                title: inline_html_attr(attrs, "title").map(|title| decode_entities(title).into()),
                ..Default::default()
            })
        }
        "s" | "del" | "strike" => TextMark::default().strikethrough(),
        "sup" => TextMark::default().superscript(),
        "sub" => TextMark::default().subscript(),
        "mark" => {
            let color = super::html::mark_color_from_values(
                inline_html_attr(attrs, "color"),
                inline_html_attr(attrs, "style"),
            )
            .unwrap_or_else(super::html::default_mark_color);
            TextMark::default().highlight(color)
        }
        _ => return None,
    })
}

fn matching_close_tag(children: &[Node], open: usize, name: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (ix, child) in children.iter().enumerate().skip(open + 1) {
        match inline_html_tag(child) {
            Some((false, tag, _)) if tag == name => depth += 1,
            Some((true, tag, _)) if tag == name => {
                if depth == 0 {
                    return Some(ix);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn parse_inline_children(
    source: &str,
    paragraph: &mut Paragraph,
    children: &[Node],
    cx: &mut NodeContext,
) -> String {
    for group in inline_groups(children) {
        match group {
            InlineGroup::Node(child) => {
                parse_paragraph(source, paragraph, child, cx);
            }
            InlineGroup::Marked(mark, nodes) => {
                merge_children_with_mark(source, paragraph, nodes, mark, cx);
            }
            InlineGroup::Quoted(open, nodes, close) => {
                parse_quoted(source, paragraph, open, nodes, close, cx);
            }
        }
    }
    normalize_inline_boundaries(paragraph)
}

/// Drops a text node's leading white space when the previous rendered
/// character is white space or a line break, so a run folded inside its node
/// stays one space across a dropped HTML comment, and nothing follows a
/// `<br>` or a hard break indented by the space the line ending became
/// (#3710). Returns the paragraph's rendered text.
///
/// The source mapping shifts with the trim: the removed white space's
/// segments and marks drop or shrink with it, so selection and copy still
/// land on the source the surviving characters were drawn from.
fn normalize_inline_boundaries(paragraph: &mut Paragraph) -> String {
    let mut at_line_start = true;
    let mut previous_white_space = false;
    let mut text =
        String::with_capacity(paragraph.children.iter().map(|node| node.text.len()).sum());

    for node in &mut paragraph.children {
        if node.custom.is_some() || node.image.is_some() {
            // Unknown rendered width: keep the white space around it.
            at_line_start = false;
            previous_white_space = false;
            continue;
        }
        if node.text == "\n" {
            // A rendered line break, from `<br>` or a hard break. White
            // space held before it is trailing and goes with the line. The
            // marks on it change nothing: a newline has no glyphs, and the
            // run after it is trimmed whether or not the break is marked.
            at_line_start = true;
            previous_white_space = false;
            text.push('\n');
            continue;
        }
        let leading = node.text.len() - node.text.trim_start_matches([' ', '\t']).len();
        // Inline code keeps its white space, so the fold stops where a code
        // mark begins: `` x `  y` `` keeps the span's leading spaces even
        // though the run before it ends with one (#3710 review).
        let code_start = node
            .marks
            .iter()
            .filter(|(range, mark)| mark.code && range.end > 0)
            .map(|(range, _)| range.start)
            .min();
        let leading = leading.min(code_start.unwrap_or(leading));
        if leading > 0 && (at_line_start || previous_white_space) {
            trim_leading_white_space(node, leading);
        }
        if node.text.is_empty() {
            continue;
        }
        at_line_start = false;
        previous_white_space = node.text.ends_with([' ', '\t']);
        text.push_str(&node.text);
    }

    paragraph
        .children
        .retain(|node| node.custom.is_some() || node.image.is_some() || !node.text.is_empty());
    text
}

/// Removes the first `count` bytes of white space from the node's text,
/// shifting its marks and source segments over the removed range.
fn trim_leading_white_space(node: &mut InlineNode, count: usize) {
    let old_text = std::mem::take(&mut node.text);
    node.text = old_text[count..].into();

    for (range, _) in &mut node.marks {
        let start = range.start.saturating_sub(count).min(node.text.len());
        let end = range.end.saturating_sub(count).min(node.text.len());
        *range = start..end.max(start);
    }
    node.marks.retain(|(range, _)| range.start < range.end);

    for range in &mut node.soft_break_ranges {
        *range = range.start.saturating_sub(count)..range.end.saturating_sub(count);
    }

    for segment in &mut node.source_segments {
        if segment.rendered.end <= count {
            // Wholly inside the dropped white space.
            segment.rendered = 0..0;
            continue;
        }
        let rendered_end = segment.rendered.end - count;
        if segment.rendered.start >= count {
            // Wholly after it: the source stays, the bytes shift.
            segment.rendered = (segment.rendered.start - count)..rendered_end;
        } else if segment.linear {
            // Straddling the cut. Linear segments map byte for byte, so the
            // dropped bytes also drop from the source; a merged run keeps
            // drawing the survivors from the bytes they came from.
            segment.source.start += count;
            segment.rendered = 0..rendered_end;
        } else {
            // A non-linear segment straddling the cut has no exact mapping
            // for its survivors; drop it rather than guess.
            segment.rendered = 0..0;
        }
    }
    node.source_segments.retain(|segment| {
        segment.rendered.start < segment.rendered.end && segment.source.start < segment.source.end
    });
}

/// Joins the lines of a text run at its soft breaks: each line ending
/// becomes a space, or, with the spaces and tabs around it, nothing when the
/// characters on both sides are East Asian wide (see
/// [`is_east_asian_wide`]). Chinese and Japanese put no spaces between
/// words, so a paragraph wrapped in the source must not gain one where it was
/// wrapped. This is CSS Text 3's segment break transformation, which drops
/// the break between two such characters; CommonMark leaves the choice to
/// the renderer.
fn join_soft_breaks(text: &str) -> (String, Vec<Range<usize>>) {
    let mut joined = String::with_capacity(text.len());
    let mut breaks: Vec<Range<usize>> = Vec::new();
    let mut rest = text;
    while let Some(line_end) = rest.find(['\r', '\n']) {
        let break_len = if rest[line_end..].starts_with("\r\n") {
            2
        } else {
            1
        };
        push_collapsed_white_space(&mut joined, &rest[..line_end]);
        rest = &rest[line_end + break_len..];

        let line = joined.trim_end_matches([' ', '\t']);
        let next = rest.trim_start_matches([' ', '\t']);
        if line.chars().next_back().is_some_and(is_east_asian_wide)
            && next.chars().next().is_some_and(is_east_asian_wide)
        {
            let offset = line.len();
            joined.truncate(offset);
            for range in breaks
                .iter_mut()
                .rev()
                .take_while(|range| range.end > offset)
            {
                *range = offset..offset;
            }
            breaks.push(offset..offset);
            rest = next;
        } else {
            push_collapsed_white_space(&mut joined, " ");
            let end = joined.len();
            breaks.push(end - 1..end);
        }
    }
    push_collapsed_white_space(&mut joined, rest);
    (joined, breaks)
}

/// Whether `c` belongs to a script written without spaces between words, as
/// CSS Text 3 decides it for segment breaks: East Asian Width F, W or H in the
/// Han, kana, Bopomofo and Yi blocks and in fullwidth and CJK punctuation.
/// Hangul is excluded, because Korean puts spaces between words.
fn is_east_asian_wide(c: char) -> bool {
    matches!(
        u32::from(c),
        0x2E80..=0x2FFF // CJK and Kangxi radicals, ideographic description
            | 0x3000..=0x303E // CJK symbols and punctuation
            | 0x3041..=0x312F // Hiragana, Katakana, Bopomofo
            | 0x3190..=0x33FF // Kanbun to CJK compatibility
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0xA4CF // CJK Unified Ideographs, Yi
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0xFE30..=0xFE4F // CJK compatibility forms
            | 0xFF01..=0xFF60 // Fullwidth forms
            | 0xFF61..=0xFF9F // Halfwidth CJK punctuation and Katakana
            | 0xFFE0..=0xFFE6 // Fullwidth signs
            | 0x1AFF0..=0x1B2FF // Kana supplements and extensions
            | 0x20000..=0x3FFFD // CJK Unified Ideographs Extensions B and later
    )
}

/// Appends text while folding runs of spaces and tabs to one space, including
/// a run continued from the end of the existing text (#3710).
fn push_collapsed_white_space(collapsed: &mut String, text: &str) {
    let mut in_white_space = collapsed.ends_with(' ');
    for ch in text.chars() {
        if matches!(ch, ' ' | '\t') {
            if !in_white_space {
                collapsed.push(' ');
                in_white_space = true;
            }
        } else {
            collapsed.push(ch);
            in_white_space = false;
        }
    }
}

fn parse_table_row(source: &str, table: &mut Table, node: &mdast::TableRow, cx: &mut NodeContext) {
    let mut row = TableRow::default();
    node.children.iter().for_each(|c| {
        match c {
            Node::TableCell(cell) => {
                parse_table_cell(source, &mut row, cell, cx);
            }
            _ => {}
        };
    });
    // GFM fixes the column count with the header/delimiter. Leave missing
    // cells implicit; the renderer places them on the shared column grid.
    row.children.truncate(table.column_aligns.len());
    table.children.push(row);
}

fn parse_table_cell(
    source: &str,
    row: &mut node::TableRow,
    node: &mdast::TableCell,
    cx: &mut NodeContext,
) {
    let mut paragraph = Paragraph::default();
    parse_inline_children(source, &mut paragraph, &node.children, cx);
    let table_cell = node::TableCell {
        children: paragraph,
        ..Default::default()
    };
    row.children.push(table_cell);
}

/// Push a text run with its existing `marks` plus `new_mark` across the full
/// run.
///
/// If the last mark already covers the full run, merge into it. Otherwise add a
/// new full-run mark. Empty runs are skipped so callers can flush freely.
fn push_merged(
    paragraph: &mut Paragraph,
    text: String,
    marks: Vec<(Range<usize>, TextMark)>,
    source_segments: Vec<SourceSegment>,
    soft_break_ranges: Vec<Range<usize>>,
    new_mark: TextMark,
) {
    if text.is_empty() {
        return;
    }

    let mut node = InlineNode::new(text)
        .marks(marks)
        .source_segments(source_segments);
    node.soft_break_ranges = soft_break_ranges;
    let len = node.text.len();
    if let Some(last) = node.marks.last_mut()
        && last.0.start == 0
        && last.0.end == len
    {
        last.1.merge(new_mark);
    } else {
        node.marks.push((0..len, new_mark));
    }
    paragraph.push(node);
}

/// Parse `children` and apply `mark` across each emitted text run.
///
/// Nested child marks are kept and shifted to match the combined text for the
/// current run, which lets nested emphasis like `**_x_**` render as both bold
/// and italic. Inline images split the run and are emitted as sibling image
/// nodes. The return value is the plain text from all children, for callers that
/// need to pass text back to their parent node.
fn merge_children_with_mark(
    source: &str,
    paragraph: &mut Paragraph,
    children: &[mdast::Node],
    mark: TextMark,
    cx: &mut NodeContext,
) -> String {
    let mut text = String::new();
    let mut merged_text = String::new();
    let mut merged_marks = Vec::new();
    let mut merged_source_segments = Vec::new();
    let mut merged_soft_breaks = Vec::new();

    for group in inline_groups(children) {
        let mut child_paragraph = Paragraph::default();
        let child_text = match group {
            InlineGroup::Node(child) => parse_paragraph(source, &mut child_paragraph, child, cx),
            InlineGroup::Marked(child_mark, nodes) => {
                merge_children_with_mark(source, &mut child_paragraph, nodes, child_mark, cx)
            }
            InlineGroup::Quoted(open, nodes, close) => {
                parse_quoted(source, &mut child_paragraph, open, nodes, close, cx)
            }
        };
        text.push_str(&child_text);

        for mut node in child_paragraph.children {
            if node.custom.is_some() {
                push_merged(
                    paragraph,
                    std::mem::take(&mut merged_text),
                    std::mem::take(&mut merged_marks),
                    std::mem::take(&mut merged_source_segments),
                    std::mem::take(&mut merged_soft_breaks),
                    mark.clone(),
                );
                if let Some((_, existing)) = node.marks.first_mut() {
                    existing.merge(mark.clone());
                } else {
                    node.marks.push((0..node.text.len(), mark.clone()));
                }
                paragraph.push(node);
                continue;
            }
            // A rendered line break ends the run: the white space after it
            // is folded like any other line start by
            // `normalize_inline_boundaries`, which only sees the break when
            // it is a node of its own.
            if node.text == "\n" {
                push_merged(
                    paragraph,
                    std::mem::take(&mut merged_text),
                    std::mem::take(&mut merged_marks),
                    std::mem::take(&mut merged_source_segments),
                    std::mem::take(&mut merged_soft_breaks),
                    mark.clone(),
                );
                paragraph.push(node);
                continue;
            }

            let merged_offset = merged_text.len();
            merged_text.push_str(&node.text);
            merged_source_segments.extend(node.source_segments.drain(..).map(|mut segment| {
                segment.rendered.start += merged_offset;
                segment.rendered.end += merged_offset;
                segment
            }));

            merged_soft_breaks.extend(
                node.soft_break_ranges
                    .into_iter()
                    .map(|range| range.start + merged_offset..range.end + merged_offset),
            );

            for (range, child_mark) in node.marks {
                merged_marks.push((
                    range.start + merged_offset..range.end + merged_offset,
                    child_mark,
                ));
            }

            if let Some(mut image) = node.image {
                if let Some(link_mark) = mark.link.clone() {
                    image.link = Some(link_mark);
                }

                // GPUI InteractiveText does not support inline images, so
                // flush the accumulated text run and emit the image as its
                // own sibling InlineNode.
                push_merged(
                    paragraph,
                    std::mem::take(&mut merged_text),
                    std::mem::take(&mut merged_marks),
                    std::mem::take(&mut merged_source_segments),
                    std::mem::take(&mut merged_soft_breaks),
                    mark.clone(),
                );
                paragraph.push(InlineNode::image(image));
            }
        }
    }

    push_merged(
        paragraph,
        merged_text,
        merged_marks,
        merged_source_segments,
        merged_soft_breaks,
        mark,
    );
    text
}

fn source_segments(
    source: &str,
    rendered: &str,
    span: Option<Span>,
    source_offset: usize,
    include_preceding_escape: bool,
) -> Vec<SourceSegment> {
    let Some(span) = span else {
        return Vec::new();
    };
    let local_start = span.start.saturating_sub(source_offset);
    let local_end = span.end.saturating_sub(source_offset);
    let Some(raw) = source.get(local_start..local_end) else {
        return Vec::new();
    };

    let mut segments = aligned_source_segments(raw, rendered, span.start, true, true);

    // The text node of an escaped character starts after its backslash. The
    // backslash and the character map as a whole; the rest of the run stays
    // linear.
    if include_preceding_escape
        && let Some(previous) = local_start.checked_sub(1)
        && source.as_bytes().get(previous) == Some(&b'\\')
        && let Some(first) = segments.first_mut()
    {
        let first_char_len = rendered[first.rendered.start..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        if first.linear && first.rendered.len() > first_char_len {
            let rest = SourceSegment {
                rendered: first.rendered.start + first_char_len..first.rendered.end,
                source: first.source.start + first_char_len..first.source.end,
                linear: true,
            };
            first.rendered.end = rest.rendered.start;
            first.source.end = rest.source.start;
            segments.insert(1, rest);
        }
        let first = &mut segments[0];
        first.source.start -= 1;
        first.linear = false;
    }
    segments
}

fn aligned_source_segments(
    raw: &str,
    rendered: &str,
    source_offset: usize,
    decode_entities: bool,
    decode_escapes: bool,
) -> Vec<SourceSegment> {
    let mut segments = Vec::new();
    let mut raw_cursor = 0;
    let mut rendered_start = 0;
    let mut whitespace_end = 0;
    let mut source_positions = None;
    let mut entity_cursor = None;
    let mut entity = None;
    // Only the final LF may absorb source-only text before it. Find the
    // preceding line boundary once instead of recounting the suffix per LF.
    let final_line_start = raw
        .strip_suffix('\n')
        .and_then(|prefix| prefix.rfind('\n'))
        .map_or(0, |newline| newline + 1);

    while rendered_start < rendered.len() {
        if decode_entities && entity_cursor != Some(raw_cursor) {
            entity = decoded_entity(&raw[raw_cursor..]);
            entity_cursor = Some(raw_cursor);
        }
        if let Some((decoded, source_len)) = &entity
            && rendered[rendered_start..].starts_with(decoded.as_str())
        {
            let rendered_end = rendered_start + decoded.len();
            push_source_segment(
                &mut segments,
                SourceSegment {
                    rendered: rendered_start..rendered_end,
                    source: (source_offset + raw_cursor)
                        ..(source_offset + raw_cursor + *source_len),
                    // Even when the decoded characters take as many bytes as the
                    // entity, as `∾̳` and `&acE;` do, they are not one for one.
                    linear: false,
                },
            );
            rendered_start = rendered_end;
            raw_cursor += *source_len;
            continue;
        }

        let rendered_char = rendered[rendered_start..]
            .chars()
            .next()
            .expect("rendered cursor must be on a character boundary");
        let rendered_end = rendered_start + rendered_char.len_utf8();
        let remainder = &raw[raw_cursor..];
        if rendered_char == ' ' && raw_cursor >= whitespace_end {
            // Reuse this boundary while consuming a run of literal spaces.
            // Otherwise a long horizontal-whitespace run also costs O(n^2).
            whitespace_end = raw_cursor
                + remainder
                    .bytes()
                    .position(|byte| !matches!(byte, b' ' | b'\t'))
                    .unwrap_or(remainder.len());
        }
        let (relative_start, source_len) = if rendered_char == ' '
            && matches!(raw.as_bytes().get(whitespace_end), Some(b'\n' | b'\r'))
        {
            let newline_len = if raw[whitespace_end..].starts_with("\r\n") {
                2
            } else {
                1
            };
            (whitespace_end - raw_cursor, newline_len)
        } else if rendered_char == '\n'
            && remainder.ends_with('\n')
            && raw_cursor >= final_line_start
        {
            (0, remainder.len())
        } else if decode_escapes
            && let Some(escaped) = remainder.strip_prefix('\\')
            && escaped.starts_with(rendered_char)
        {
            (0, 1 + rendered_char.len_utf8())
        } else if remainder.starts_with(rendered_char) {
            (0, rendered_char.len_utf8())
        } else if let Some(source_start) =
            source_char_offset(raw, raw_cursor, rendered_char, &mut source_positions)
        {
            (source_start - raw_cursor, rendered_char.len_utf8())
        } else {
            // Decoded entities and other source-only syntax have no exact
            // rendered-byte mapping. Leave a rendered gap for this
            // character, but keep aligning later characters in the node.
            rendered_start = rendered_end;
            continue;
        };
        let source_start = raw_cursor + relative_start;
        let source_end = source_start + source_len;
        push_source_segment(
            &mut segments,
            SourceSegment {
                rendered: rendered_start..rendered_end,
                source: (source_offset + source_start)..(source_offset + source_end),
                linear: source_len == rendered_char.len_utf8(),
            },
        );
        raw_cursor = source_end;
        rendered_start = rendered_end;
    }
    segments
}

fn source_char_offset(
    raw: &str,
    raw_cursor: usize,
    character: char,
    positions: &mut Option<BTreeMap<char, Vec<usize>>>,
) -> Option<usize> {
    if let Some(positions) = positions.as_ref() {
        let offsets = positions.get(&character)?;
        return offsets
            .get(offsets.partition_point(|&offset| offset < raw_cursor))
            .copied();
    }
    if let Some(offset) = raw[raw_cursor..].find(character) {
        return Some(raw_cursor + offset);
    }

    // Successful searches advance raw_cursor, so their scans do not overlap.
    // A missing character does not advance it. Index the remaining source only
    // after the first miss so later gaps cannot repeatedly scan that suffix.
    let mut indexed = BTreeMap::<char, Vec<usize>>::new();
    for (offset, character) in raw[raw_cursor..].char_indices() {
        indexed
            .entry(character)
            .or_default()
            .push(raw_cursor + offset);
    }
    *positions = Some(indexed);
    None
}

/// Pushes `segment`, merging it into the previous one when both are linear and
/// adjacent, so that a merged run still maps byte for byte. Any other segment
/// is kept whole on its own.
fn push_source_segment(segments: &mut Vec<SourceSegment>, segment: SourceSegment) {
    if let Some(previous) = segments.last_mut()
        && previous.linear
        && segment.linear
        && previous.rendered.end == segment.rendered.start
        && previous.source.end == segment.source.start
    {
        previous.rendered.end = segment.rendered.end;
        previous.source.end = segment.source.end;
    } else {
        segments.push(segment);
    }
}

/// `source` with the character references in it decoded.
fn decode_entities(source: &str) -> String {
    let mut decoded = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];
        let (text, len) = decoded_entity(rest).unwrap_or_else(|| ("&".into(), 1));
        decoded.push_str(&text);
        rest = &rest[len..];
    }
    decoded.push_str(rest);
    decoded
}

fn decoded_entity(source: &str) -> Option<(String, usize)> {
    let candidate = source.strip_prefix('&')?;
    let candidate_end = candidate
        .bytes()
        .position(|byte| byte == b';' || !(byte.is_ascii_alphanumeric() || byte == b'#'))?;
    if candidate.as_bytes()[candidate_end] != b';' {
        return None;
    }
    let semicolon = candidate_end + 1;
    let name = &source[1..=semicolon];
    let decoded = if let Some(number) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X"))
    {
        decoded_number(number.strip_suffix(';')?, 16)?
    } else if let Some(number) = name.strip_prefix('#') {
        decoded_number(number.strip_suffix(';')?, 10)?
    } else {
        let &(first, second) = html5ever::data::NAMED_ENTITIES.get(name)?;
        let mut decoded = char::from_u32(first)?.to_string();
        if second != 0 {
            decoded.push(char::from_u32(second)?);
        }
        decoded
    };
    Some((decoded, semicolon + 1))
}

/// A numeric character reference as the parser renders it: a code point that
/// cannot stand in text (NUL, other C0 and C1 controls, a surrogate, or one past
/// U+10FFFF) becomes U+FFFD.
fn decoded_number(number: &str, radix: u32) -> Option<String> {
    let code = u32::from_str_radix(number, radix).ok()?;
    let character = char::from_u32(code)
        .filter(|character| {
            !matches!(
                character,
                '\0'..='\u{08}' | '\u{0B}' | '\u{0E}'..='\u{1F}' | '\u{7F}'..='\u{9F}'
            )
        })
        .unwrap_or(char::REPLACEMENT_CHARACTER);
    Some(character.to_string())
}

fn code_source_segments(
    source: &str,
    code: &str,
    span: Option<Span>,
    source_offset: usize,
) -> Vec<SourceSegment> {
    let Some(span) = span else {
        return Vec::new();
    };
    let Some(raw) = source
        .get(span.start.saturating_sub(source_offset)..span.end.saturating_sub(source_offset))
    else {
        return Vec::new();
    };
    let trimmed = raw.trim_start();
    let fence = trimmed
        .chars()
        .next()
        .filter(|character| matches!(character, '`' | '~'))
        .map(|character| {
            let len = trimmed
                .chars()
                .take_while(|candidate| candidate == &character)
                .count();
            (character, len)
        })
        .filter(|(_, len)| *len >= 3);
    let (body_start, body_end) = if let Some((fence, fence_len)) = fence {
        let start = raw.find('\n').map_or(raw.len(), |newline| newline + 1);
        let last_line = raw.rfind('\n').map_or(start, |newline| newline + 1);
        let closing = raw[last_line..].trim();
        let is_closing = closing.chars().count() >= fence_len
            && closing.chars().all(|character| character == fence);
        (start, if is_closing { last_line } else { raw.len() })
    } else {
        (0, raw.len())
    };

    aligned_source_segments(
        &raw[body_start..body_end],
        code,
        span.start + body_start,
        false,
        false,
    )
}

fn mapped_inline(
    source: &str,
    text: impl Into<SharedString>,
    node: &mdast::Node,
    cx: &NodeContext,
) -> InlineNode {
    let text = text.into();
    let span = node.position().map(|position| Span {
        start: cx.offset + position.start.offset,
        end: cx.offset + position.end.offset,
    });
    let segments = source_segments(
        source,
        &text,
        span,
        cx.offset,
        matches!(node, Node::Text(_)),
    );
    InlineNode::new(text).source_segments(segments)
}

fn append_inline_html_blocks(paragraph: &mut Paragraph, blocks: Vec<BlockNode>) -> Option<String> {
    let mut text = String::new();

    for block in blocks {
        match block {
            BlockNode::Root { children, .. } => {
                text.push_str(&append_inline_html_blocks(paragraph, children)?);
            }
            BlockNode::Paragraph(html_paragraph) => {
                text.push_str(&html_paragraph.text());
                for child in html_paragraph.children {
                    paragraph.push(child);
                }
            }
            BlockNode::Break { .. } => {
                text.push('\n');
                paragraph.push(InlineNode::new("\n"));
            }
            _ => return None,
        }
    }

    Some(text)
}

fn parse_paragraph(
    source: &str,
    paragraph: &mut Paragraph,
    node: &mdast::Node,
    cx: &mut NodeContext,
) -> String {
    let span = node.position().map(|pos| Span {
        start: cx.offset + pos.start.offset,
        end: cx.offset + pos.end.offset,
    });
    if let Some(span) = span {
        paragraph.set_span(span);
    }

    let parse_cx = MarkdownParseContext::new(source, cx.offset);
    if let Some(mut custom) = cx.markdown_extensions.parse_inline(node, &parse_cx) {
        custom.set_span(span);
        let custom = custom.with_inline_source(parse_cx.node_source(node).unwrap_or_default());
        let text = custom.as_text().to_string();
        paragraph.push(InlineNode::custom(custom));
        return text;
    }

    let mut text = String::new();

    match node {
        Node::Paragraph(val) => {
            text.push_str(&parse_inline_children(source, paragraph, &val.children, cx));
        }
        Node::Text(val) => {
            // A CommonMark *soft* break lives inside this value as a plain
            // line ending. The renderer treats a newline in a text run as a
            // line break, so a paragraph hard-wrapped in the source would
            // render one visual line per source line instead of reflowing to
            // the available width. Join the lines at soft breaks, with a space
            // or, between CJK characters, without one (`join_soft_breaks`);
            // *hard* breaks never reach here, they arrive as their own
            // Node::Break.
            //
            // mdast hands the line ending over exactly as the source wrote it,
            // so a CRLF document still carries its carriage return here. Take
            // the CR with the newline: dropping only the newline would strand
            // the CR in the middle of the reflowed line.
            //
            // Runs of spaces and tabs then fold to one space, the way
            // `white-space: normal` draws them (#3710); the source mapping
            // re-aligns over the folded bytes on its own. Leading runs at a
            // line break — after `<br>` or a hard break — are dropped by
            // `normalize_inline_boundaries`, which sees the nodes whole.
            let (joined, soft_break_ranges) = join_soft_breaks(&val.value);
            text = joined;
            let mut inline = mapped_inline(source, text.clone(), node, cx);
            inline.soft_break_ranges = soft_break_ranges;
            paragraph.push(inline);
        }
        Node::Emphasis(val) => {
            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark::default().italic(),
                cx,
            );
        }
        Node::Strong(val) => {
            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark::default().bold(),
                cx,
            );
        }
        Node::Delete(val) => {
            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark::default().strikethrough(),
                cx,
            );
        }
        Node::InlineCode(val) => {
            text = val.value.clone();
            let span = node.position().map(|position| Span {
                start: cx.offset + position.start.offset,
                end: cx.offset + position.end.offset,
            });
            paragraph.push(
                InlineNode::new(text.clone())
                    .source_segments(code_source_segments(source, &text, span, cx.offset))
                    .marks(vec![(0..text.len(), TextMark::default().code())]),
            );
        }
        Node::Link(val) => {
            let link_mark = Some(LinkMark {
                url: val.url.clone().into(),
                title: val.title.clone().map(|s| s.into()),
                ..Default::default()
            });

            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark {
                    link: link_mark,
                    ..Default::default()
                },
                cx,
            );
        }
        Node::Image(raw) => {
            paragraph.push_image(ImageNode {
                url: raw.url.clone().into(),
                title: raw.title.clone().map(|t| t.into()),
                alt: Some(raw.alt.clone().into()),
                span: raw.position.as_ref().map(|position| Span {
                    start: cx.offset + position.start.offset,
                    end: cx.offset + position.end.offset,
                }),
                ..Default::default()
            });
        }
        Node::ImageReference(raw) => {
            if let Some(definition) = cx
                .link_refs
                .as_ref()
                .and_then(|refs| refs.get(raw.identifier.as_str()))
            {
                paragraph.push_image(ImageNode {
                    url: definition.url.clone().into(),
                    title: definition.title.clone(),
                    alt: Some(raw.alt.clone().into()),
                    span,
                    ..Default::default()
                });
            }
        }
        Node::Break(_) => {
            // Hard line break (trailing two spaces / backslash). Mirror the
            // inline-HTML <br> path: emit a newline inline node so the break
            // renders instead of silently concatenating adjacent lines.
            text.push('\n');
            paragraph.push(mapped_inline(source, "\n", node, cx));
        }
        Node::InlineMath(raw) => {
            // Math parsing is on by default, so ordinary prose that merely
            // contains dollar signs ("spent $5 and $10") arrives here as a
            // math node whenever no inline plugin claimed it. Emitting
            // `raw.value` would drop the delimiters and restyle the run as
            // code, silently rewriting what the author typed. Fall back to the
            // original source so unclaimed math stays literal.
            text = parse_cx
                .node_source(node)
                .map(str::to_string)
                .unwrap_or_else(|| raw.value.clone());
            paragraph.push(mapped_inline(source, text.clone(), node, cx));
        }
        Node::MdxTextExpression(raw) => {
            text = raw.value.clone();
            let span = node.position().map(|position| Span {
                start: cx.offset + position.start.offset,
                end: cx.offset + position.end.offset,
            });
            paragraph.push(
                InlineNode::new(text.clone())
                    .source_segments(code_source_segments(source, &text, span, cx.offset))
                    .marks(vec![(0..text.len(), TextMark::default())]),
            );
        }
        Node::Html(val) => match super::html::parse(&val.value, cx) {
            Ok(el) => {
                if let Some(inline_text) =
                    append_inline_html_blocks(paragraph, Arc::unwrap_or_clone(el.blocks))
                {
                    text = inline_text;
                } else {
                    if cfg!(debug_assertions) {
                        tracing::warn!("unsupported inline html tag: {:#?}", val.value);
                    }
                }
            }
            Err(err) => {
                if cfg!(debug_assertions) {
                    tracing::warn!("failed parsing html: {:#?}", err);
                }

                text.push_str(&val.value);
            }
        },
        Node::FootnoteReference(reference) => {
            match cx.footnotes.reference(&reference.identifier, span) {
                // Its number, raised and linked to the footnote, standing for
                // the whole `[^label]` it was written as.
                Some((number, _)) => {
                    text = number.to_string();
                    let link = LinkMark {
                        url: format!("#{}", footnote_fragment(number)).into(),
                        ..Default::default()
                    };
                    let segments = span
                        .map(|span| SourceSegment {
                            rendered: 0..text.len(),
                            source: span.start..span.end,
                            linear: false,
                        })
                        .into_iter()
                        .collect();
                    paragraph.push(
                        InlineNode::new(text.clone())
                            .source_segments(segments)
                            .marks(vec![(
                                0..text.len(),
                                TextMark::default().link(link).superscript(),
                            )]),
                    );
                }
                // The parser only makes a reference of `[^label]` when a
                // footnote is defined as `label`, but one that nests too deep
                // became plain text, so this keeps what was written.
                None => {
                    text = parse_cx
                        .node_source(node)
                        .map_or_else(|| format!("[^{}]", reference.identifier), str::to_string);
                    paragraph.push(mapped_inline(source, text.clone(), node, cx));
                }
            }
        }
        Node::LinkReference(link) => {
            // With its address, which a copy of the link takes along.
            let definition = cx
                .link_refs
                .as_ref()
                .and_then(|refs| refs.get(link.identifier.as_str()));
            let link_mark = definition.cloned().unwrap_or_else(|| LinkMark {
                url: "".into(),
                title: link.label.clone().map(Into::into),
                identifier: Some(link.identifier.clone().into()),
            });

            text = merge_children_with_mark(
                source,
                paragraph,
                &link.children,
                TextMark {
                    link: Some(link_mark),
                    ..Default::default()
                },
                cx,
            );
        }
        _ => {
            if cfg!(debug_assertions) {
                tracing::warn!("unsupported inline node: {:#?}", node);
            }
        }
    }

    text
}

/// The footnotes of a Markdown document while it is converted: the
/// definitions taken out of the tree, numbered in the order they are first
/// referenced, as GFM numbers them.
#[derive(Debug, Default, Clone)]
pub(crate) struct Footnotes {
    /// Each footnote by its normalized identifier. The first definition of an
    /// identifier wins, as with link definitions.
    footnotes: HashMap<String, Footnote>,
    /// The identifiers of the referenced footnotes, the footnote numbered `n`
    /// at `n - 1`.
    numbered: Vec<String>,
}

#[derive(Debug, Clone)]
struct Footnote {
    definition: mdast::FootnoteDefinition,
    /// Its number, once it is referenced.
    number: Option<usize>,
    /// Where each reference to it was written, in the order they were met.
    references: Vec<Option<Span>>,
}

impl Footnotes {
    fn new(definitions: Vec<mdast::FootnoteDefinition>) -> Self {
        let mut footnotes = HashMap::with_capacity(definitions.len());
        for definition in definitions {
            footnotes
                .entry(definition.identifier.clone())
                .or_insert_with(|| Footnote {
                    definition,
                    number: None,
                    references: Vec::new(),
                });
        }
        Self {
            footnotes,
            numbered: Vec::new(),
        }
    }

    /// Records a reference to the footnote `identifier`, written at `span`.
    /// Returns the footnote's number and which reference to it this is, both
    /// counting from 1, or `None` when no footnote is defined as
    /// `identifier`.
    fn reference(&mut self, identifier: &str, span: Option<Span>) -> Option<(usize, usize)> {
        let footnote = self.footnotes.get_mut(identifier)?;
        let number = *footnote.number.get_or_insert_with(|| {
            self.numbered.push(identifier.to_string());
            self.numbered.len()
        });
        footnote.references.push(span);
        Some((number, footnote.references.len()))
    }

    /// Takes out the content of the footnote numbered `number`, with where its
    /// definition was written, or `None` when no footnote has that number.
    fn take_numbered(&mut self, number: usize) -> Option<(Vec<Node>, Option<Position>)> {
        let identifier = self.numbered.get(number.checked_sub(1)?)?;
        let definition = &mut self.footnotes.get_mut(identifier)?.definition;
        Some((
            std::mem::take(&mut definition.children),
            definition.position.clone(),
        ))
    }

    /// How many references there are to the footnote numbered `number`.
    fn reference_count(&self, number: usize) -> usize {
        number
            .checked_sub(1)
            .and_then(|ix| self.footnotes.get(self.numbered.get(ix)?))
            .map_or(0, |footnote| footnote.references.len())
    }

    /// Where each footnote link's target was written, by the fragment the
    /// link names: each referenced footnote, and each reference to one.
    /// `offset` is where the parsed text starts in the document.
    fn targets(self, offset: usize) -> HashMap<SharedString, Span> {
        let mut targets = HashMap::new();
        for (ix, identifier) in self.numbered.iter().enumerate() {
            let number = ix + 1;
            let Some(footnote) = self.footnotes.get(identifier) else {
                continue;
            };
            if let Some(position) = &footnote.definition.position {
                targets.insert(
                    footnote_fragment(number).into(),
                    Span {
                        start: offset + position.start.offset,
                        end: offset + position.end.offset,
                    },
                );
            }
            for (nth, span) in footnote.references.iter().enumerate() {
                if let Some(span) = span {
                    targets.insert(footnote_reference_fragment(number, nth + 1).into(), *span);
                }
            }
        }
        targets
    }
}

/// The fragment a footnote reference links to, the footnote numbered
/// `number`.
fn footnote_fragment(number: usize) -> String {
    format!("fn-{number}")
}

/// The fragment the back link to a reference links to: the `nth` reference to
/// the footnote numbered `number`, counting from 1. The first goes without its
/// count, as in GFM.
fn footnote_reference_fragment(number: usize, nth: usize) -> String {
    match nth {
        1 => format!("fnref-{number}"),
        _ => format!("fnref-{number}-{nth}"),
    }
}

/// Takes every footnote definition out of `node`, in document order, wherever
/// it is written: GFM draws them at the end, and only those referenced.
fn take_footnote_definitions(node: &mut Node, definitions: &mut Vec<mdast::FootnoteDefinition>) {
    let Some(children) = node.children_mut() else {
        return;
    };
    let mut ix = 0;
    while ix < children.len() {
        if matches!(children[ix], Node::FootnoteDefinition(_)) {
            let Node::FootnoteDefinition(mut definition) = children.remove(ix) else {
                unreachable!();
            };
            // A definition nested in another one is still its own footnote.
            let mut nested = Vec::new();
            for child in &mut definition.children {
                take_footnote_definitions(child, &mut nested);
            }
            definitions.push(definition);
            definitions.append(&mut nested);
            continue;
        }
        take_footnote_definitions(&mut children[ix], definitions);
        ix += 1;
    }
}

/// The referenced footnotes as the numbered list GFM ends a document with,
/// each followed by a `↩` link back to each of its references (`↩²` for the
/// second one), or `None` when none is referenced.
fn footnote_list(source: &str, cx: &mut NodeContext) -> Option<BlockNode> {
    // Converting a footnote may reference one not numbered yet, which is
    // numbered after the others and converted in its turn.
    let mut items = Vec::new();
    while let Some((children, position)) = cx.footnotes.take_numbered(items.len() + 1) {
        let span = new_span(position, cx);
        let children: Vec<BlockNode> = children
            .into_iter()
            .map(|child| ast_to_node(source, child, cx))
            .collect();
        items.push((children, span));
    }
    if items.is_empty() {
        return None;
    }

    // Only now is every reference known: a later footnote can refer back to
    // an earlier one.
    let children = items
        .into_iter()
        .enumerate()
        .map(|(ix, (mut children, span))| {
            let number = ix + 1;
            let references = cx.footnotes.reference_count(number);
            match children.last_mut() {
                Some(BlockNode::Paragraph(paragraph)) => {
                    paragraph.push(back_links(number, references, true));
                }
                _ => {
                    let mut paragraph = Paragraph::default();
                    paragraph.push(back_links(number, references, false));
                    children.push(BlockNode::Paragraph(paragraph));
                }
            }
            BlockNode::ListItem {
                spread: children.len() > 1,
                children,
                checked: None,
                task_marker: None,
                span,
            }
        })
        .collect();
    Some(BlockNode::List {
        children,
        ordered: true,
        start: Some(1),
        span: None,
    })
}

/// The `↩` links back to each of the `references` to the footnote numbered
/// `number`, the second and later ones with their count raised, as in GFM.
/// `leading_space` puts a space before the first link too, to follow the text
/// of the footnote.
fn back_links(number: usize, references: usize, leading_space: bool) -> InlineNode {
    let mut text = String::new();
    let mut marks = Vec::with_capacity(references * 2);
    for nth in 1..=references {
        if leading_space || nth > 1 {
            text.push(' ');
        }
        let link = TextMark::default().link(LinkMark {
            url: format!("#{}", footnote_reference_fragment(number, nth)).into(),
            ..Default::default()
        });
        let start = text.len();
        text.push('↩');
        marks.push((start..text.len(), link.clone()));
        if nth > 1 {
            let start = text.len();
            text.push_str(&nth.to_string());
            marks.push((start..text.len(), link.superscript()));
        }
    }
    InlineNode::new(text).marks(marks)
}

/// Definitions may follow their references or live inside a container. The
/// parser normalizes identifiers; CommonMark uses the first definition.
fn collect_definitions(node: &Node, definitions: &mut BTreeMap<String, LinkMark>) {
    if let Node::Definition(def) = node {
        definitions
            .entry(def.identifier.clone())
            .or_insert_with(|| LinkMark {
                url: def.url.clone().into(),
                identifier: Some(def.identifier.clone().into()),
                title: def.title.clone().map(Into::into),
            });
    }
    if let Some(children) = node.children() {
        for child in children {
            collect_definitions(child, definitions);
        }
    }
}

/// How an HTML block leaves a `<div>` open for the blocks after it.
enum HtmlBlockDiv {
    /// Opens a `<div>` it does not close, with the alignment of its `align`.
    Open(Option<TextAlign>),
    /// Is the `</div>` closing one.
    Close,
}

fn html_block_div(node: &Node) -> Option<HtmlBlockDiv> {
    let Node::Html(html) = node else {
        return None;
    };
    let value = html.value.trim();
    let lower = value.to_ascii_lowercase();
    if lower == "</div>" {
        return Some(HtmlBlockDiv::Close);
    }
    if !lower.starts_with("<div") || lower.contains("</div") {
        return None;
    }
    let tag_end = value.find('>')?;
    let attrs = value[4..tag_end].trim_end_matches('/');
    if !attrs.is_empty() && !attrs.starts_with(char::is_whitespace) {
        return None;
    }
    let align = inline_html_attr(attrs, "align").and_then(|align| {
        match align.trim().to_ascii_lowercase().as_str() {
            "left" => Some(TextAlign::Left),
            "center" => Some(TextAlign::Center),
            "right" => Some(TextAlign::Right),
            _ => None,
        }
    });
    Some(HtmlBlockDiv::Open(align))
}

fn ast_to_document(source: &str, mut root: mdast::Node, cx: &mut NodeContext) -> ParsedDocument {
    let mut definitions = BTreeMap::new();
    collect_definitions(&root, &mut definitions);
    for (identifier, definition) in definitions {
        cx.add_ref(identifier.into(), definition);
    }
    let mut footnote_definitions = Vec::new();
    take_footnote_definitions(&mut root, &mut footnote_definitions);
    let defines_footnotes = !footnote_definitions.is_empty();
    cx.footnotes = Footnotes::new(footnote_definitions);

    let root = match root {
        Node::Root(r) => r,
        _ => panic!("expected root node"),
    };

    let has_surfaces = cx.markdown_extensions.has_block_surfaces();
    // The `align` of each `<div>` an HTML block opened and a later one
    // closes, as in a README's `<div align="center">`, a blank line, Markdown,
    // then `</div>`. The Markdown between them is aligned as in a browser.
    let mut open_divs: Vec<Option<TextAlign>> = vec![];
    let mut blocks = root
        .children
        .into_iter()
        .map(|node| {
            let div = html_block_div(&node);
            let align = open_divs.iter().rev().find_map(|align| *align);
            let block = match node {
                Node::Blockquote(quote) if has_surfaces => blockquote_to_node(source, quote, cx),
                node => ast_to_node(source, node, cx),
            };
            match div {
                Some(HtmlBlockDiv::Open(align)) => {
                    open_divs.push(align);
                    block
                }
                Some(HtmlBlockDiv::Close) => {
                    open_divs.pop();
                    block
                }
                None => match align {
                    Some(align) => {
                        let span = block.span();
                        BlockNode::Root {
                            children: vec![block],
                            align: Some(align),
                            indent: false,
                            span,
                        }
                    }
                    None => block,
                },
            }
        })
        .collect::<Vec<_>>();
    let footnotes = defines_footnotes.then(|| {
        blocks.extend(footnote_list(source, cx));
        Arc::new(std::mem::take(&mut cx.footnotes).targets(cx.offset))
    });
    ParsedDocument {
        source: source.to_string().into(),
        blocks: Arc::new(blocks),
        footnotes,
    }
}

/// A top-level blockquote, which is a block surface when it opens with the
/// marker of a registered one.
fn blockquote_to_node(
    source: &str,
    mut quote: mdast::Blockquote,
    cx: &mut NodeContext,
) -> BlockNode {
    let Some(name) = take_surface_marker(source, &mut quote, cx) else {
        return ast_to_node(source, Node::Blockquote(quote), cx);
    };
    let children = quote
        .children
        .into_iter()
        .map(|child| ast_to_node(source, child, cx))
        .collect();
    BlockNode::Surface {
        name,
        children,
        span: new_span(quote.position, cx),
    }
}

/// Removes the marker line that names a registered block surface from the
/// start of `quote`, and returns that name.
///
/// As in a GitHub alert, the marker `[!name]` is alone on the first line of
/// the first paragraph, and the lines after it are that paragraph's text. The
/// name matches ASCII-case-insensitively.
fn take_surface_marker(
    source: &str,
    quote: &mut mdast::Blockquote,
    cx: &NodeContext,
) -> Option<SharedString> {
    let Some(Node::Paragraph(paragraph)) = quote.children.first_mut() else {
        return None;
    };
    let Some(Node::Text(text)) = paragraph.children.first_mut() else {
        return None;
    };
    let (line, rest) = match text.value.split_once('\n') {
        Some((line, rest)) => (line.strip_suffix('\r').unwrap_or(line), Some(rest)),
        None => (text.value.as_str(), None),
    };
    // An escaped `\[` or a character reference reads as the same text, but
    // writes a literal, so the marker must appear as is in the source. The
    // text of an escape starts after its backslash.
    let start = text.position.as_ref()?.start.offset;
    if source.get(..start)?.ends_with('\\') || !source.get(start..)?.starts_with(line) {
        return None;
    }
    let name = line.strip_prefix("[!")?.strip_suffix(']')?;
    let name = cx.markdown_extensions.block_surface_name(name)?;
    match rest {
        // The next line goes on in this text, which starts after the line's
        // blockquote marker in the source.
        Some(rest) => {
            let rest = rest.to_string();
            let position = text.position.as_mut()?;
            let line_start =
                source[position.start.offset..].find('\n')? + position.start.offset + 1;
            let content = source[line_start..].trim_start_matches([' ', '\t']);
            let content = content.strip_prefix('>').unwrap_or(content);
            let content = content.trim_start_matches([' ', '\t']);
            let offset = source.len() - content.len();
            position.start = Point::new(position.start.line + 1, offset - line_start + 1, offset);
            text.value = rest;
            if text.value.is_empty() {
                paragraph.children.remove(0);
            }
        }
        // The marker ends the paragraph or a hard break ends its line.
        None => match paragraph.children.get(1) {
            None => {
                paragraph.children.clear();
            }
            Some(Node::Break(_)) => {
                paragraph.children.drain(..2);
            }
            Some(_) => return None,
        },
    }
    // The paragraph starts where its first remaining child does.
    match paragraph.children.first() {
        Some(first) => {
            if let Some(start) = first.position().map(|first| first.start.clone())
                && let Some(position) = paragraph.position.as_mut()
            {
                position.start = start;
            }
        }
        None => {
            quote.children.remove(0);
        }
    }
    Some(name)
}

fn new_span(pos: Option<markdown::unist::Position>, cx: &NodeContext) -> Option<Span> {
    let pos = pos?;

    Some(Span {
        start: cx.offset + pos.start.offset,
        end: cx.offset + pos.end.offset,
    })
}

/// The `[ ]` / `[x]` marker of a task list item, which mdast does not keep.
///
/// The marker opens the item's first paragraph. Before it in the item come
/// only the list marker, whitespace, line prefixes and link reference
/// definitions, so it is the first `[` after the definitions.
fn task_marker_span(source: &str, item: &mdast::ListItem, cx: &NodeContext) -> Option<Span> {
    item.checked?;
    let mut from = item.position.as_ref()?.start.offset;
    for definition in item
        .children
        .iter()
        .take_while(|child| !matches!(child, Node::Paragraph(_)))
    {
        from = definition.position()?.end.offset;
    }
    let bytes = source.as_bytes();
    let open = from + bytes.get(from..)?.iter().position(|&byte| byte == b'[')?;
    let close = open + bytes[open..].iter().position(|&byte| byte == b']')?;
    Some(Span {
        start: cx.offset + open,
        end: cx.offset + close + 1,
    })
}

fn ast_to_node(source: &str, value: mdast::Node, cx: &mut NodeContext) -> BlockNode {
    let span = new_span(value.position().cloned(), cx);
    let parse_cx = MarkdownParseContext::new(source, cx.offset);
    if let Some(mut node) = cx.markdown_extensions.parse_block(&value, &parse_cx) {
        node.set_span(span);
        return BlockNode::Custom {
            node,
            state: Default::default(),
        };
    }

    match value {
        Node::Root(_) => unreachable!("node::Root should be handled separately"),
        Node::Paragraph(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);
            paragraph.span = new_span(val.position, cx);
            BlockNode::Paragraph(paragraph)
        }
        Node::Blockquote(val) => {
            let children = val
                .children
                .into_iter()
                .map(|c| ast_to_node(source, c, cx))
                .collect();
            BlockNode::Blockquote {
                children,
                span: new_span(val.position, cx),
            }
        }
        Node::List(list) => {
            let children = list
                .children
                .into_iter()
                .map(|c| ast_to_node(source, c, cx))
                .collect();
            BlockNode::List {
                ordered: list.ordered,
                start: list.start,
                children,
                span: new_span(list.position, cx),
            }
        }
        Node::ListItem(val) => {
            let task_marker = task_marker_span(source, &val, cx);
            let children = val
                .children
                .into_iter()
                .map(|c| ast_to_node(source, c, cx))
                .collect();
            BlockNode::ListItem {
                children,
                spread: val.spread,
                checked: val.checked,
                task_marker,
                span: new_span(val.position, cx),
            }
        }
        Node::Break(val) => BlockNode::Break {
            html: false,
            span: new_span(val.position, cx),
        },
        Node::Code(raw) => {
            let span = new_span(raw.position, cx);
            let segments = code_source_segments(source, &raw.value, span, cx.offset);
            BlockNode::CodeBlock(
                CodeBlock::new(raw.value.into(), raw.lang.map(Into::into), span)
                    .with_meta(raw.meta.map(Into::into))
                    .source_segments(segments),
            )
        }
        Node::Heading(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);

            BlockNode::Heading {
                level: val.depth,
                children: paragraph,
                span: new_span(val.position, cx),
            }
        }
        Node::Math(val) => {
            let span = new_span(val.position, cx);
            let segments = code_source_segments(source, &val.value, span, cx.offset);
            BlockNode::CodeBlock(
                CodeBlock::new(val.value.into(), None, span).source_segments(segments),
            )
        }
        Node::Html(val) => match super::html::parse(&val.value, cx) {
            Ok(el) => BlockNode::Root {
                children: Arc::unwrap_or_clone(el.blocks),
                align: None,
                indent: false,
                span: new_span(val.position, cx),
            },
            Err(err) => {
                if cfg!(debug_assertions) {
                    tracing::warn!("error parsing html: {:#?}", err);
                }

                BlockNode::Paragraph(Paragraph::new(val.value))
            }
        },
        Node::MdxFlowExpression(val) => {
            let span = new_span(val.position, cx);
            let segments = code_source_segments(source, &val.value, span, cx.offset);
            BlockNode::CodeBlock(
                CodeBlock::new(val.value.into(), Some("mdx".into()), span)
                    .source_segments(segments),
            )
        }
        Node::Yaml(val) => BlockNode::CodeBlock(CodeBlock::new(
            val.value.into(),
            Some("yml".into()),
            new_span(val.position, cx),
        )),
        Node::Toml(val) => BlockNode::CodeBlock(CodeBlock::new(
            val.value.into(),
            Some("toml".into()),
            new_span(val.position, cx),
        )),
        Node::MdxJsxTextElement(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);
            paragraph.span = new_span(val.position, cx);
            BlockNode::Paragraph(paragraph)
        }
        Node::MdxJsxFlowElement(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);
            paragraph.span = new_span(val.position, cx);
            BlockNode::Paragraph(paragraph)
        }
        Node::ThematicBreak(val) => BlockNode::HorizontalRule {
            span: new_span(val.position, cx),
        },
        Node::Table(val) => {
            let mut table = Table::default();
            table.column_aligns = val
                .align
                .clone()
                .into_iter()
                .map(|align| align.into())
                .collect();
            val.children.iter().for_each(|c| {
                if let Node::TableRow(row) = c {
                    parse_table_row(source, &mut table, row, cx);
                }
            });
            table.span = new_span(val.position, cx);

            BlockNode::Table(table)
        }
        Node::Definition(def) => BlockNode::Definition {
            identifier: def.identifier.clone().into(),
            url: def.url.clone().into(),
            title: def.title.clone().map(|s| s.into()),
            span: new_span(def.position, cx),
        },
        _ => {
            if cfg!(debug_assertions) {
                tracing::warn!("unsupported node: {:#?}", value);
            }
            BlockNode::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::node::TextScript;
    use gpui::ParentElement;

    #[test]
    fn parser_panic_falls_back_to_plain_text() {
        // markdown 1.0.0 panics on this input (wooorm/markdown-rs#275).
        let source = "a\n===\n---\nb\n===";
        let document = parse(source, &mut NodeContext::default()).expect("parse");
        assert_eq!(document.source.as_ref(), source);
        let [BlockNode::Paragraph(paragraph)] = document.blocks.as_slice() else {
            panic!("expected one paragraph, got {:?}", document.blocks);
        };
        let text: String = paragraph.children.iter().map(|c| c.text.as_ref()).collect();
        assert_eq!(text, "a\n===\n---\nb\n===");
    }

    use crate::text::{MarkdownExtensions, MarkdownNode, MarkdownPlugin};

    /// The alignment of each top-level block of `source`.
    fn top_level_aligns(source: &str) -> Vec<(String, Option<TextAlign>)> {
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        document
            .blocks
            .iter()
            .map(|block| {
                let align = match block {
                    BlockNode::Root { align, .. } => *align,
                    _ => None,
                };
                (block.text().trim().to_string(), align)
            })
            .filter(|(text, _)| !text.is_empty())
            .collect()
    }

    #[test]
    fn test_markdown_inside_an_aligned_div() {
        let center = Some(TextAlign::Center);
        let source = "<div align=\"center\">\n\n# Title\n\nSubtitle\n\n</div>\n\nBody";
        assert_eq!(
            top_level_aligns(source),
            vec![
                ("Title".to_string(), center),
                ("Subtitle".to_string(), center),
                ("Body".to_string(), None),
            ]
        );

        // A `<div>` without `align` keeps the outer one.
        let source = "<div align=\"right\">\n\n<div>\n\nInner\n\n</div>\n\nOuter\n\n</div>";
        assert_eq!(
            top_level_aligns(source),
            vec![
                ("Inner".to_string(), Some(TextAlign::Right)),
                ("Outer".to_string(), Some(TextAlign::Right)),
            ]
        );

        // A one-block `<p align>` is aligned by the HTML parser.
        let mut cx = NodeContext::default();
        let document = parse("<p align=\"center\">Logo</p>\n\nBody", &mut cx).unwrap();
        let BlockNode::Root { children, .. } = &document.blocks[0] else {
            panic!("expected a root, got {:?}", document.blocks[0]);
        };
        assert!(matches!(
            &children[0],
            BlockNode::Root {
                align: Some(TextAlign::Center),
                ..
            }
        ));
    }

    fn first_paragraph(block: &BlockNode) -> Option<&Paragraph> {
        match block {
            BlockNode::Paragraph(paragraph)
            | BlockNode::Heading {
                children: paragraph,
                ..
            } => Some(paragraph),
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => children.iter().find_map(first_paragraph),
            _ => None,
        }
    }

    fn first_code_block(block: &BlockNode) -> Option<&CodeBlock> {
        match block {
            BlockNode::CodeBlock(code) => Some(code),
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => children.iter().find_map(first_code_block),
            _ => None,
        }
    }

    fn selected_rendered_range(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = document
            .blocks
            .iter()
            .find_map(first_paragraph)
            .expect("expected paragraph");
        let rendered = paragraph.text();
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(rendered.into());
        state.selection = Some(selection.into());
        drop(state);
        document.selected_source_range()
    }

    fn select_rendered_range(source: &str, selection: Range<usize>) -> Range<usize> {
        selected_rendered_range(source, selection).expect("source range")
    }

    fn selected_code_range(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let code = document
            .blocks
            .iter()
            .find_map(first_code_block)
            .expect("expected code block");
        code.set_selection(selection);
        document.selected_source_range()
    }

    fn selected_mdx_rendered_range(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
        let mut cx = NodeContext {
            markdown_extensions: Arc::new(MarkdownExtensions::default().mdx()),
            ..Default::default()
        };
        let document = parse(source, &mut cx).unwrap();
        let paragraph = document
            .blocks
            .iter()
            .find_map(first_paragraph)
            .expect("expected MDX paragraph");
        let rendered = paragraph.text();
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(rendered.into());
        state.selection = Some(selection.into());
        drop(state);
        document.selected_source_range()
    }

    fn selected_mdx_code(source: &str, selected_text: &str) -> Option<Range<usize>> {
        let mut cx = NodeContext {
            markdown_extensions: Arc::new(MarkdownExtensions::default().mdx()),
            ..Default::default()
        };
        let document = parse(source, &mut cx).unwrap();
        let code = document
            .blocks
            .iter()
            .find_map(first_code_block)
            .expect("expected MDX code block");
        let code_text = code.code();
        let start = code_text.find(selected_text).expect("selected MDX code");
        code.set_selection(start..start + selected_text.len());
        document.selected_source_range()
    }

    #[test]
    fn table_rows_keep_missing_cells_implicit() {
        let mut cx = NodeContext::default();
        let document = parse(
            "| A | B | C |\n| --- | --- | --- |\n| one |\n| two | three | four | ignored |\n| five | | six |\n",
            &mut cx,
        )
        .unwrap();
        let BlockNode::Table(table) = &document.blocks[0] else {
            panic!("expected table");
        };
        assert_eq!(table.column_aligns.len(), 3);
        assert_eq!(
            table
                .children
                .iter()
                .map(|row| row.children.len())
                .collect::<Vec<_>>(),
            [3, 1, 3, 3]
        );
        assert_eq!(table.children[1].children[0].children.text(), "one");
        assert_eq!(table.children[2].children[2].children.text(), "four");
        assert!(table.children[3].children[1].children.text().is_empty());
        assert_eq!(table.children[3].children[2].children.text(), "six");
    }

    #[test]
    fn sparse_table_cell_count_tracks_source_cells() {
        for (columns, rows) in [(32, 64), (64, 128)] {
            let source = format!(
                "{}|\n{}|\n{}",
                "|h".repeat(columns),
                "|---".repeat(columns),
                "|x|\n".repeat(rows),
            );
            let mut cx = NodeContext::default();
            let document = parse(&source, &mut cx).unwrap();
            let BlockNode::Table(table) = &document.blocks[0] else {
                panic!("expected table");
            };
            assert_eq!(table.column_aligns.len(), columns);
            assert_eq!(table.children.len(), rows + 1);
            assert_eq!(table.children[0].children.len(), columns);
            assert!(
                table.children[1..]
                    .iter()
                    .all(|row| row.children.len() == 1)
            );
            assert_eq!(
                table
                    .children
                    .iter()
                    .map(|row| row.children.len())
                    .sum::<usize>(),
                columns + rows
            );
        }
    }

    #[test]
    fn selected_source_range_uses_the_selected_identical_styled_occurrence() {
        let source = "**same** then **same**";
        assert_eq!(select_rendered_range(source, 10..14), 16..20);
    }

    #[test]
    fn selected_source_range_maps_partial_styled_text() {
        let source = "**same** then **same**";
        assert_eq!(select_rendered_range(source, 11..13), 17..19);
    }

    #[test]
    fn source_segments_compact_contiguous_one_to_one_mappings() {
        let source = "plain text";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        assert_eq!(
            paragraph.children[0].source_segments,
            vec![SourceSegment {
                rendered: 0..source.len(),
                source: 0..source.len(),
                linear: true,
            }]
        );

        assert_eq!(select_rendered_range(source, 2..7), 2..7);
    }

    #[test]
    fn source_alignment_compacts_long_whitespace_runs() {
        for raw in [
            "a ".repeat(16_384),
            format!("a{}b", " ".repeat(32_768)),
            format!("a{}b\n", " \t".repeat(16_384)),
        ] {
            let segments = aligned_source_segments(&raw, &raw, 7, true, true);
            assert_eq!(
                segments,
                vec![SourceSegment {
                    rendered: 0..raw.len(),
                    source: 7..7 + raw.len(),
                    linear: true,
                }]
            );
            assert!(
                segments.capacity() < 64,
                "compaction must not retain a per-character allocation"
            );
        }
    }

    #[test]
    fn source_alignment_preserves_multiline_code_and_final_newline() {
        let raw = "x\n".repeat(16_384);
        let rendered = &raw[..raw.len() - 1];
        assert_eq!(
            aligned_source_segments(&raw, rendered, 4, false, false),
            vec![SourceSegment {
                rendered: 0..rendered.len(),
                source: 4..4 + rendered.len(),
                linear: true,
            }]
        );
        assert_eq!(
            aligned_source_segments("a\n> \n", "a\n\n", 0, false, false),
            vec![
                SourceSegment {
                    rendered: 0..2,
                    source: 0..2,
                    linear: true,
                },
                SourceSegment {
                    rendered: 2..3,
                    source: 2..5,
                    linear: false,
                },
            ]
        );
    }

    #[test]
    fn source_alignment_keeps_soft_breaks_and_entities_atomic() {
        assert_eq!(
            aligned_source_segments("a \r\nb", "a b", 9, true, true),
            vec![
                SourceSegment {
                    rendered: 0..1,
                    source: 9..10,
                    linear: true,
                },
                SourceSegment {
                    rendered: 1..2,
                    source: 11..13,
                    linear: false,
                },
                SourceSegment {
                    rendered: 2..3,
                    source: 13..14,
                    linear: true,
                },
            ]
        );
        let entity = "&NotEqualTilde;";
        let decoded = "\u{2242}\u{338}";
        assert_eq!(
            aligned_source_segments(entity, decoded, 3, true, true),
            vec![SourceSegment {
                rendered: 0..decoded.len(),
                source: 3..3 + entity.len(),
                linear: false,
            }]
        );
    }

    #[test]
    fn source_alignment_resumes_after_unmapped_characters() {
        let raw = "abc".repeat(4_096);
        let mut positions = None;
        assert_eq!(source_char_offset(&raw, 0, 'b', &mut positions), Some(1));
        assert!(positions.is_none(), "successful scans need no index");
        assert_eq!(
            source_char_offset(&raw, 0, '\u{fffd}', &mut positions),
            None
        );
        assert!(positions.is_some(), "failed scans must not be repeated");
        assert_eq!(source_char_offset(&raw, 2, 'b', &mut positions), Some(4));
        assert_eq!(
            source_char_offset(&raw, raw.len(), 'a', &mut positions),
            None
        );

        let missing = "\u{fffd}".repeat(4_096);
        assert_eq!(
            aligned_source_segments(&raw, &format!("{missing}abc"), 5, true, true),
            vec![SourceSegment {
                rendered: missing.len()..missing.len() + 3,
                source: 5..8,
                linear: true,
            }]
        );
        assert_eq!(
            aligned_source_segments("&amp;z", &format!("{missing}&z"), 0, true, true),
            vec![
                SourceSegment {
                    rendered: missing.len()..missing.len() + 1,
                    source: 0..5,
                    linear: false,
                },
                SourceSegment {
                    rendered: missing.len() + 1..missing.len() + 2,
                    source: 5..6,
                    linear: true,
                },
            ]
        );
    }

    #[test]
    fn source_alignment_parses_long_text_and_code_without_selection() {
        let source = format!("{}end", "a ".repeat(4_096));
        let mut cx = NodeContext::default();
        let document = parse(&source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        assert_eq!(paragraph.text(), source);
        let segments = &paragraph.children[0].source_segments;
        assert_eq!(segments.len(), 1);
        assert!(segments.capacity() < 64);
        assert_eq!(segments[0].source, 0..source.len());
        assert_eq!(
            selected_rendered_range(&source, source.len() - 3..source.len()),
            Some(source.len() - 3..source.len())
        );

        let body = "x\n".repeat(4_096);
        let source = format!("```\n{body}```");
        let document = parse(&source, &mut cx).unwrap();
        assert!(first_code_block(&document.blocks[0]).is_some());
        assert_eq!(
            selected_code_range(&source, body.len() - 2..body.len() - 1),
            Some(body.len() + 2..body.len() + 3)
        );
    }

    #[test]
    fn source_segments_keep_non_linear_mappings_atomic() {
        let source = r"a\* &amp; b";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        let segments = &paragraph.children[0].source_segments;

        assert!(
            segments.len() < paragraph.children[0].text.chars().count(),
            "ordinary characters should be compacted into runs"
        );
        assert!(segments.contains(&SourceSegment {
            rendered: 1..2,
            source: 1..3,
            linear: false,
        }));
        assert!(segments.contains(&SourceSegment {
            rendered: 3..4,
            source: 4..9,
            linear: false,
        }));

        assert_eq!(select_rendered_range(source, 1..2), 1..3);
        assert_eq!(select_rendered_range(source, 3..4), 4..9);
    }

    #[test]
    fn source_segments_keep_an_entity_as_long_as_its_characters_atomic() {
        // `&acE;` decodes to `∾̳`: five bytes each, but not one for one.
        let source = "a &acE; b";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        assert_eq!(paragraph.children[0].text.as_ref(), "a ∾̳ b");
        assert_eq!(
            paragraph.children[0].source_segments,
            vec![
                SourceSegment {
                    rendered: 0..2,
                    source: 0..2,
                    linear: true,
                },
                SourceSegment {
                    rendered: 2..7,
                    source: 2..7,
                    linear: false,
                },
                SourceSegment {
                    rendered: 7..9,
                    source: 7..9,
                    linear: true,
                },
            ]
        );
        // Selecting the combining mark alone reports the whole entity.
        assert_eq!(select_rendered_range(source, 5..7), 2..7);
    }

    #[test]
    fn selected_source_range_crosses_style_boundaries() {
        let source = "left **bold** right";
        assert_eq!(select_rendered_range(source, 2..12), 2..16);
    }

    #[test]
    fn selected_source_range_maps_inline_code_in_merged_styled_node() {
        let source = "**left `code` right**";
        assert_eq!(selected_rendered_range(source, 5..9), Some(8..12));
    }

    #[test]
    fn selected_source_range_maps_inline_code_delimiters_and_boundaries() {
        let source = "`code` x";
        assert_eq!(selected_rendered_range(source, 0..4), Some(1..5));
        assert_eq!(selected_rendered_range(source, 5..6), Some(7..8));
        assert_eq!(selected_rendered_range(source, 3..6), Some(4..8));

        let padded = "`` code ` value ``";
        assert_eq!(selected_rendered_range(padded, 0..4), Some(3..7));
        assert_eq!(selected_rendered_range(padded, 5..6), Some(8..9));

        let literal_entity = "`&amp;`";
        assert_eq!(selected_rendered_range(literal_entity, 0..5), Some(1..6));
    }

    #[test]
    fn selected_source_range_keeps_inline_code_escapes_literal() {
        assert_eq!(select_rendered_range("`a\\\\b`", 1..2), 2..3);
        assert_eq!(select_rendered_range("`a\\\\b`", 2..3), 3..4);
        assert_eq!(select_rendered_range(r"`a\*b`", 1..2), 2..3);
        assert_eq!(select_rendered_range(r"`a\*b`", 2..3), 3..4);
        // The same punctuation is still an escape outside code.
        assert_eq!(select_rendered_range(r"a\*b", 1..2), 1..3);
    }

    #[test]
    fn selected_source_range_maps_footnote_reference_syntax() {
        // Renders as `before1 after`: the number stands for all of `[^note]`.
        let source = "before[^note] after\n\n[^note]: body";
        assert_eq!(selected_rendered_range(source, 0..6), Some(0..6));
        assert_eq!(selected_rendered_range(source, 6..7), Some(6..13));
        assert_eq!(selected_rendered_range(source, 7..13), Some(13..19));
        assert_eq!(selected_rendered_range(source, 4..9), Some(4..15));
    }

    #[test]
    fn selected_source_range_maps_mdx_text_expression_body() {
        let source = "before {value + 1} after";
        assert_eq!(selected_mdx_rendered_range(source, 7..16), Some(8..17));
        assert_eq!(selected_mdx_rendered_range(source, 4..19), Some(4..21));
    }

    #[test]
    fn selected_source_range_maps_mdx_flow_expression_body() {
        let source = "{\n  value + 1\n}";
        assert_eq!(selected_mdx_code(source, "value + 1"), Some(4..13));
        assert_eq!(selected_mdx_code(source, "lue +"), Some(6..11));
    }

    #[test]
    fn selected_source_range_maps_math_block_body() {
        let source = "$$\nx + y\n$$";
        assert_eq!(selected_code_range(source, 0..5), Some(3..8));
        assert_eq!(selected_code_range(source, 2..3), Some(5..6));
    }

    #[test]
    fn selected_source_range_rejects_mapped_block_plus_unmappable_entity() {
        let source = "mapped\n\nA &amp; B";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let [BlockNode::Paragraph(mapped), BlockNode::Paragraph(entity)] =
            document.blocks.as_slice()
        else {
            panic!("expected two paragraphs");
        };
        mapped.state.lock().unwrap().selection = Some((0..6).into());

        entity.state.lock().unwrap().selection = Some((2..2).into());
        assert_eq!(document.selected_source_range(), Some(0..6));

        entity.state.lock().unwrap().selection = Some((2..3).into());
        assert_eq!(document.selected_source_range(), Some(0..15));
    }

    #[test]
    fn selected_source_range_maps_fenced_code_body_after_matching_info_string() {
        let source = "```rust\nrust\n```";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected code block");
        };
        code.set_selection(0..4);

        assert_eq!(document.selected_source_range(), Some(8..12));
    }

    #[test]
    fn selected_source_range_maps_each_literal_backslash_in_fenced_code() {
        let source = "```\na\\\\b\n```";
        assert_eq!(selected_code_range(source, 1..2), Some(5..6));
        assert_eq!(selected_code_range(source, 2..3), Some(6..7));
        assert_eq!(selected_code_range(source, 1..3), Some(5..7));
        let punctuation = "```\na\\*b\n```";
        assert_eq!(selected_code_range(punctuation, 1..2), Some(5..6));
        assert_eq!(selected_code_range(punctuation, 2..3), Some(6..7));
        assert_eq!(selected_code_range("```\na\\\\b\r\n```", 1..3), Some(5..7));
        let multiline = "```\na\\\\\nb\n```";
        assert_eq!(selected_code_range(multiline, 1..2), Some(5..6));
        assert_eq!(selected_code_range(multiline, 2..3), Some(6..7));
        assert_eq!(selected_code_range(multiline, 3..4), Some(7..8));
        assert_eq!(selected_code_range(multiline, 4..5), Some(8..9));
    }

    #[test]
    fn selected_source_range_excludes_closing_fence_candidate() {
        let source = "````text\n```\n````";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected code block");
        };
        code.set_selection(0..3);

        assert_eq!(document.selected_source_range(), Some(9..12));
    }

    #[test]
    fn selected_source_range_maps_indented_code_content() {
        let source = "    rust";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected code block");
        };
        code.set_selection(0..4);

        assert_eq!(document.selected_source_range(), Some(4..8));
    }

    #[test]
    fn selected_source_range_maps_multiline_indented_code() {
        let source = "    one\n    two\n    three";
        assert_eq!(selected_code_range(source, 0..3), Some(4..7));
        assert_eq!(selected_code_range(source, 4..7), Some(12..15));
        assert_eq!(selected_code_range(source, 0..13), Some(4..25));
    }

    #[test]
    fn selected_source_range_maps_literal_backslashes_in_indented_code() {
        let source = "    one\n    a\\\\b";
        assert_eq!(selected_code_range(source, 5..6), Some(13..14));
        assert_eq!(selected_code_range(source, 6..7), Some(14..15));
        assert_eq!(selected_code_range(source, 5..7), Some(13..15));
    }

    #[test]
    fn selected_source_range_maps_fenced_code_nested_in_a_list() {
        let source = "- ```rust\n  one\n  two\n  ```";
        assert_eq!(selected_code_range(source, 0..3), Some(12..15));
        assert_eq!(selected_code_range(source, 4..7), Some(18..21));
        assert_eq!(selected_code_range(source, 0..7), Some(12..21));
    }

    #[test]
    fn selected_source_range_maps_literal_backslashes_in_nested_fences() {
        for source in ["- ```\n  a\\\\b\n  ```", "> ```\n> a\\\\b\n> ```"] {
            assert_eq!(selected_code_range(source, 1..2), Some(9..10));
            assert_eq!(selected_code_range(source, 2..3), Some(10..11));
        }
    }

    fn task_markers(block: &BlockNode, markers: &mut Vec<Range<usize>>) {
        match block {
            BlockNode::ListItem {
                children,
                task_marker,
                ..
            } => {
                markers.extend(task_marker.map(|span| span.start..span.end));
                children
                    .iter()
                    .for_each(|child| task_markers(child, markers));
            }
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::List { children, .. } => children
                .iter()
                .for_each(|child| task_markers(child, markers)),
            _ => {}
        }
    }

    #[test]
    fn task_marker_is_the_bracketed_check_wherever_the_item_text_starts() {
        for (source, marker) in [
            // The item text opens with a `[` of its own.
            ("- [ ] [link](https://example.com)", "[ ]"),
            ("> - [x] quoted", "[x]"),
            ("- [X]\n  on the next line", "[X]"),
            (
                "- [a]: https://example.com\n  [ ] after a definition",
                "[ ]",
            ),
        ] {
            let document = parse(source, &mut NodeContext::default()).unwrap();
            let mut markers = Vec::new();
            for block in document.blocks.iter() {
                task_markers(block, &mut markers);
            }
            let start = source.rfind(marker).unwrap();
            assert_eq!(markers, vec![start..start + marker.len()], "{source:?}");
        }
    }

    #[test]
    fn selected_source_range_maps_fenced_code_nested_in_a_blockquote() {
        let source = "> ```\n> one\n> two\n> ```";
        assert_eq!(selected_code_range(source, 0..3), Some(8..11));
        assert_eq!(selected_code_range(source, 4..7), Some(14..17));
        assert_eq!(selected_code_range(source, 0..7), Some(8..17));
    }

    #[test]
    fn selected_source_range_maps_fenced_code_with_blank_lines_and_repeated_text() {
        let source = "```\nsame\n\nsame\n```";
        assert_eq!(selected_code_range(source, 0..4), Some(4..8));
        assert_eq!(selected_code_range(source, 6..10), Some(10..14));
        assert_eq!(selected_code_range(source, 0..10), Some(4..14));
    }

    #[test]
    fn selected_source_range_maps_the_whole_markdown_escape() {
        assert_eq!(selected_rendered_range(r"\*", 0..1), Some(0..2));
    }

    #[test]
    fn selected_source_range_maps_text_after_an_escape_character_for_character() {
        let source = r"\*abc";
        assert_eq!(select_rendered_range(source, 0..1), 0..2);
        assert_eq!(select_rendered_range(source, 2..3), 3..4);
        assert_eq!(select_rendered_range(source, 0..2), 0..3);
        // Only punctuation escapes, so a backslash before a letter is text.
        let source = r"\été";
        assert_eq!(select_rendered_range(source, 0..1), 0..1);
        assert_eq!(select_rendered_range(source, 1..3), 1..3);
    }

    #[test]
    fn selected_source_range_maps_after_an_escaped_backslash() {
        let source = r"a\\b";
        assert_eq!(select_rendered_range(source, 1..2), 1..3);
        assert_eq!(select_rendered_range(source, 2..3), 3..4);
        assert_eq!(select_rendered_range(source, 1..3), 1..4);

        let repeated = r"\\\\b";
        assert_eq!(select_rendered_range(repeated, 2..3), 4..5);
    }

    #[test]
    fn selected_source_range_does_not_borrow_an_escape_from_the_previous_node() {
        let source = r"a\\$x$";
        assert_eq!(select_rendered_range(source, 2..3), 3..4);
        assert_eq!(select_rendered_range(source, 1..3), 1..4);
    }

    #[test]
    fn selected_source_range_does_not_shift_a_hard_break_after_an_escape() {
        let source = "a\\\\  \nb";
        assert_eq!(select_rendered_range(source, 2..3), 3..6);
        assert_eq!(select_rendered_range(source, 1..3), 1..6);
    }

    /// The three shapes of #3710, drawn the way a browser draws
    /// CommonMark's HTML: a run of spaces folds to one, a dropped comment
    /// leaves one, and nothing follows a `<br>` indented by the space its
    /// line ending became.
    #[test]
    fn white_space_folds_like_html() {
        let mut cx = NodeContext::default();
        let document = parse(
            "two  spaces\n\nText <!-- note --> after.\n\nline one<br>\nline two",
            &mut cx,
        )
        .unwrap();
        let paragraphs: Vec<String> = document
            .blocks
            .iter()
            .filter_map(|block| match block {
                BlockNode::Paragraph(paragraph) => Some(
                    paragraph
                        .children
                        .iter()
                        .map(|node| node.text.as_ref())
                        .collect(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(
            paragraphs,
            ["two spaces", "Text after.", "line one\nline two"]
        );
    }

    /// A line break inside an inline element folds the white space after
    /// it like any other line start: the marks the break carries change
    /// nothing, and the run after it is trimmed the same way.
    #[test]
    fn white_space_folds_after_a_marked_break() {
        for (source, expected) in [
            ("**line one<br>\nline two**", "line one\nline two"),
            ("<u>line one<br></u>\nline two", "line one\nline two"),
            ("<b>a<br></b>\nb", "a\nb"),
            ("**a<br>\n   b**", "a\nb"),
            ("a<br><br>b", "a\n\nb"),
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();
            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph, source {source:?}");
            };
            let text: String = paragraph
                .children
                .iter()
                .map(|node| node.text.as_ref())
                .collect();
            assert_eq!(text, expected, "source {source:?}");
        }
    }

    /// A code span keeps its white space, so a fold that starts when the run
    /// before the span ends with a space must not reach into the span
    /// (follow-up to #3710, from the review of #3949).
    #[test]
    fn white_space_folds_do_not_reach_into_a_code_span() {
        for (source, expected) in [
            ("x `  y`", "x   y"),
            ("`  y` x", "  y x"),
            ("x *`  y`*", "x   y"),
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();
            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph");
            };
            let text: String = paragraph
                .children
                .iter()
                .map(|node| node.text.as_ref())
                .collect();
            assert_eq!(text, expected, "source {source:?}");
        }
    }

    #[test]
    fn selected_source_range_survives_a_folded_space_run() {
        let source = "two  spaces";
        // Rendered "two spaces" is ten bytes: the second source space folds
        // away, so the drawn space maps to the first source space, and the
        // run after it maps to the run after it.
        assert_eq!(select_rendered_range(source, 0..4), 0..4);
        assert_eq!(select_rendered_range(source, 3..4), 3..4);
        assert_eq!(select_rendered_range(source, 4..5), 5..6);
        assert_eq!(select_rendered_range(source, 4..10), 5..11);
    }

    #[test]
    fn selected_source_range_survives_a_dropped_comment() {
        let source = "Text <!-- note --> after.";
        // Rendered "Text after.": the comment drops out and the space after
        // it folds, so "after." maps past the whole comment.
        assert_eq!(select_rendered_range(source, 0..4), 0..4);
        assert_eq!(select_rendered_range(source, 5..11), 19..25);
    }

    #[test]
    fn selected_source_range_drops_the_space_after_a_break() {
        let source = "line one<br>\nline two";
        // Rendered "line one\nline two" is seventeen bytes: "line two"
        // starts at ten, flush against the break.
        assert_eq!(selected_rendered_range(source, 9..17), Some(13..21));
        assert_eq!(selected_rendered_range(source, 10..17), Some(14..21));
    }

    #[test]
    fn selected_source_range_includes_a_trailing_inline_image() {
        let source = "before ![alt](image.png)";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let image = paragraph
            .children
            .iter()
            .find(|child| child.image.is_some())
            .expect("expected image");
        let mut state = image.state.lock().unwrap();
        state.set_text("before ".into());
        state.selection = Some((0..7).into());
        drop(state);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_includes_a_leading_inline_image() {
        let source = "![alt](image.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(" after".into());
        state.selection = Some((0..6).into());
        drop(state);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_includes_an_enclosed_inline_image() {
        let source = "before ![alt](image.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let image = paragraph
            .children
            .iter()
            .find(|child| child.image.is_some())
            .expect("expected image");
        let mut before = image.state.lock().unwrap();
        before.set_text("before ".into());
        before.selection = Some((0..7).into());
        drop(before);
        let mut after = paragraph.state.lock().unwrap();
        after.set_text(" after".into());
        after.selection = Some((0..6).into());
        drop(after);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_excludes_an_unreached_inline_image() {
        let source = "before ![alt](image.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let image = paragraph
            .children
            .iter()
            .find(|child| child.image.is_some())
            .expect("expected image");
        let mut before = image.state.lock().unwrap();
        before.set_text("before ".into());
        before.selection = Some((0..3).into());
        drop(before);

        assert_eq!(document.selected_source_range(), Some(0..3));

        image.state.lock().unwrap().selection = None;
        let after_start = source.find("after").unwrap();
        let mut after = paragraph.state.lock().unwrap();
        after.set_text(" after".into());
        after.selection = Some((2..6).into());
        drop(after);

        assert_eq!(
            document.selected_source_range(),
            Some(after_start + 1..source.len())
        );
    }

    #[test]
    fn selected_source_range_includes_consecutive_inline_images() {
        let source = "![first](one.png)![second](two.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(" after".into());
        state.selection = Some((0..6).into());
        drop(state);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_maps_decoded_entity_to_its_source_syntax() {
        let source = "A &amp; B";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(paragraph.text(), "A & B");

        assert_eq!(selected_rendered_range(source, 2..3), Some(2..7));
    }

    #[test]
    fn selected_source_range_maps_around_named_and_numeric_entities() {
        let source = "Copyright &copy; &#x1F600; &#169; 2024";
        assert_eq!(selected_rendered_range(source, 0..9), Some(0..9));
        assert_eq!(selected_rendered_range(source, 10..12), Some(10..16));
        assert_eq!(selected_rendered_range(source, 13..17), Some(17..26));
        assert_eq!(selected_rendered_range(source, 18..20), Some(27..33));
        assert_eq!(selected_rendered_range(source, 21..25), Some(34..38));
        assert_eq!(selected_rendered_range(source, 8..22), Some(8..35));
    }

    #[test]
    fn selected_source_range_maps_numeric_entities_rendered_as_replacement_characters() {
        // `&#0;`, `&#xD800;` and `&#x110000;` render as U+FFFD, three bytes long.
        let source = "a &#0; &#xD800; &#x110000; b";
        assert_eq!(selected_rendered_range(source, 2..5), Some(2..6));
        assert_eq!(selected_rendered_range(source, 6..9), Some(7..15));
        assert_eq!(selected_rendered_range(source, 10..13), Some(16..26));
        assert_eq!(selected_rendered_range(source, 14..15), Some(27..28));
    }

    #[test]
    fn selected_source_range_maps_soft_breaks_with_source_prefixes() {
        assert_eq!(selected_rendered_range("a\n   b", 0..1), Some(0..1));
        assert_eq!(selected_rendered_range("a\n   b", 2..3), Some(5..6));
        assert_eq!(selected_rendered_range("a\n   b", 0..3), Some(0..6));

        assert_eq!(selected_rendered_range("> a\n> b", 0..1), Some(2..3));
        assert_eq!(selected_rendered_range("> a\n> b", 2..3), Some(6..7));
        assert_eq!(selected_rendered_range("> a\n> b", 0..3), Some(2..7));

        assert_eq!(selected_rendered_range("- a\n  b", 0..1), Some(2..3));
        assert_eq!(selected_rendered_range("- a\n  b", 2..3), Some(6..7));
        assert_eq!(selected_rendered_range("- a\n  b", 0..3), Some(2..7));
    }

    #[test]
    fn selected_source_range_maps_soft_breaks_with_trailing_spaces_and_crlf() {
        assert_eq!(selected_rendered_range("a \nb", 0..1), Some(0..1));
        assert_eq!(selected_rendered_range("a \nb", 1..2), Some(2..3));
        assert_eq!(selected_rendered_range("a \nb", 2..3), Some(3..4));
        assert_eq!(selected_rendered_range("a \nb", 0..3), Some(0..4));

        assert_eq!(selected_rendered_range("a \r\nb", 1..2), Some(2..4));
        assert_eq!(selected_rendered_range("a \r\nb", 2..3), Some(4..5));

        assert_eq!(selected_rendered_range("a\r\nb", 0..1), Some(0..1));
        assert_eq!(selected_rendered_range("a\r\nb", 2..3), Some(3..4));
        assert_eq!(selected_rendered_range("a\r\nb", 0..3), Some(0..4));
    }

    #[test]
    fn test_nested_emphasis_merges_text_marks() {
        let mut cx = NodeContext::default();
        let document = parse("This has **_bold and italic_** text.", &mut cx).unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        let bold_italic = paragraph
            .children
            .iter()
            .find(|child| child.text.as_ref() == "bold and italic")
            .expect("expected emphasized text");

        assert!(
            bold_italic
                .marks
                .iter()
                .any(|(_, mark)| mark.bold && mark.italic),
            "nested emphasis should produce a bold and italic mark"
        );
    }

    #[test]
    fn test_reference_images() {
        for (reference, alt) in [
            ("![Alt &amp; text][PiCtUrE]", "Alt & text"),
            ("![picture][]", "picture"),
            ("![picture]", "picture"),
        ] {
            for destination in [
                "https://example.com/image.png",
                "./image.png",
                "file:///image.png",
                "data:image/png;base64,iVBORw0KGgo=",
            ] {
                let source =
                    format!("Before {reference} after.\n\n[picture]: {destination} \"Title\"\n");
                let mut cx = NodeContext {
                    offset: 17,
                    ..Default::default()
                };
                let document = parse(&source, &mut cx).unwrap();
                let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
                assert_eq!(paragraph.children.len(), 3, "{source}");
                assert_eq!(paragraph.children[0].text.as_ref(), "Before ");
                assert_eq!(paragraph.children[2].text.as_ref(), " after.");
                let image = paragraph.children[1].as_image().expect("reference image");
                assert_eq!(image.url.as_ref(), destination);
                assert_eq!(image.alt.as_deref(), Some(alt));
                assert_eq!(image.title.as_deref(), Some("Title"));
                assert_eq!(
                    image.span,
                    Some(Span {
                        start: 24,
                        end: 24 + reference.len()
                    })
                );
                assert_eq!(image.width, None);
                assert_eq!(image.height, None);
                match image.source() {
                    gpui::ImageSource::Image(_) => assert!(destination.starts_with("data:")),
                    gpui::ImageSource::Resource(gpui::Resource::Uri(uri)) => {
                        assert!(!destination.starts_with("data:"));
                        assert_eq!(uri.as_ref(), destination);
                    }
                    _ => panic!("unexpected image source"),
                }
            }
        }
    }

    #[test]
    fn test_reference_image_definition_lookup() {
        let source = "![alt][Some   LABEL]\n\n> [some label]: first.png\n\n[some label]: second.png \"Ignored\"\n";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
        let image = paragraph.children[0].as_image().expect("reference image");
        assert_eq!(image.url.as_ref(), "first.png");
        assert_eq!(image.title, None);
        assert_eq!(image.alt.as_deref(), Some("alt"));

        let source = "[picture]: image.png\n\n[![alt][picture]](https://example.com)";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
        let image = paragraph.children[0]
            .as_image()
            .expect("linked reference image");
        assert_eq!(image.url.as_ref(), "image.png");
        assert_eq!(
            image.link.as_ref().unwrap().url.as_ref(),
            "https://example.com"
        );

        let source = "![missing][unknown] ![collapsed][] ![shortcut]";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
        assert_eq!(paragraph.text(), source);
        assert!(
            paragraph
                .children
                .iter()
                .all(|child| child.as_image().is_none())
        );
    }

    #[test]
    fn test_inline_html_image_stays_in_markdown_paragraph() {
        let mut cx = NodeContext::default();
        let document = parse(
            r#"Before <img src="https://example.com/avatar.png" alt="Avatar" width="32" height="32" /> after."#,
            &mut cx,
        )
        .unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        assert_eq!(paragraph.children.len(), 3);
        assert_eq!(paragraph.children[0].text.as_ref(), "Before ");
        assert_eq!(paragraph.children[2].text.as_ref(), " after.");

        let image = paragraph.children[1]
            .image
            .as_ref()
            .expect("expected inline html image");
        assert_eq!(image.url.as_ref(), "https://example.com/avatar.png");
        assert_eq!(image.width, Some(gpui::px(32.).into()));
        assert_eq!(image.height, Some(gpui::px(32.).into()));
    }

    #[test]
    fn test_inline_html_image_without_size_stays_in_markdown_paragraph() {
        let mut cx = NodeContext::default();
        let document = parse(
            r#"Before <img src="https://avatars.githubusercontent.com/u/5518"> after."#,
            &mut cx,
        )
        .unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        assert_eq!(paragraph.children.len(), 3);
        assert_eq!(paragraph.children[0].text.as_ref(), "Before ");
        assert_eq!(paragraph.children[2].text.as_ref(), " after.");

        let image = paragraph.children[1]
            .image
            .as_ref()
            .expect("expected inline html image");
        assert_eq!(
            image.url.as_ref(),
            "https://avatars.githubusercontent.com/u/5518"
        );
        assert_eq!(image.width, None);
        assert_eq!(image.height, None);
    }

    /// A CommonMark soft break — a bare line ending inside a paragraph —
    /// reflows to a space, so prose hard-wrapped in the source fills the
    /// available width instead of keeping the source's line structure.
    ///
    /// Every line ending CommonMark recognises has to collapse, not just LF:
    /// mdast passes the source's bytes through, so a CRLF document would
    /// otherwise strand its carriage return in the middle of the line.
    #[test]
    fn test_soft_break_reflows_to_space() {
        for source in [
            "this sentence\ncontinues as a soft wrap",
            "this sentence\r\ncontinues as a soft wrap",
            "this sentence\rcontinues as a soft wrap",
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();

            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph");
            };

            assert_eq!(paragraph.children.len(), 1, "source: {source:?}");
            assert_eq!(
                paragraph.children[0].text.as_ref(),
                "this sentence continues as a soft wrap",
                "source: {source:?}"
            );
            assert_eq!(paragraph.children[0].soft_break_ranges(), &[13..14]);
        }
    }

    #[test]
    fn editor_host_can_distinguish_soft_breaks_from_typed_spaces() {
        let mut cx = NodeContext::default();
        let document = parse("# T\n\nLine four.\nLine five.\n", &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[1] else {
            panic!("expected paragraph");
        };
        let run = &paragraph.children()[0];

        assert_eq!(run.text(), "Line four. Line five.");
        assert_eq!(run.soft_break_ranges(), &[10..11]);
    }

    #[test]
    fn soft_break_ranges_follow_marked_runs_and_cjk_joins() {
        let mut cx = NodeContext::default();
        let document = parse("**前*中文\n日文* tail\nend**", &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let run = &paragraph.children()[0];

        assert_eq!(run.text(), "前中文日文 tail end");
        assert_eq!(run.soft_break_ranges(), &[9..9, 20..21]);
    }

    /// The two breaks stay distinguishable in one paragraph: the soft one
    /// reflows into the run, the hard one keeps its own newline node.
    ///
    /// This is the invariant the soft-break collapse rests on — a hard break
    /// arrives as `Node::Break` and never as a newline inside `Node::Text`.
    #[test]
    fn test_soft_break_reflows_while_hard_break_survives() {
        let mut cx = NodeContext::default();
        let document = parse("a\nb  \nc", &mut cx).unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        let texts: Vec<_> = paragraph
            .children
            .iter()
            .map(|child| child.text.as_ref())
            .collect();
        assert_eq!(texts, ["a b", "\n", "c"]);
        assert_eq!(paragraph.children()[0].soft_break_ranges(), &[1..2]);
        assert!(paragraph.children()[1].soft_break_ranges().is_empty());
    }

    /// A soft break between two characters of a script written without
    /// spaces joins the lines directly; a space would split a word. Between
    /// anything else, Hangul included, it still reflows to a space.
    #[test]
    fn soft_break_between_cjk_characters_joins_without_a_space() {
        for (source, expected) in [
            ("第一行\n第二行", "第一行第二行"),
            ("第一行\r\n第二行", "第一行第二行"),
            ("第一行\r第二行", "第一行第二行"),
            ("第一行 \n  第二行", "第一行第二行"),
            ("日本語の\nテキスト", "日本語のテキスト"),
            ("句子结束。\n下一句", "句子结束。下一句"),
            ("（括号）\n继续", "（括号）继续"),
            ("ｶﾀｶﾅ\nｶﾀｶﾅ", "ｶﾀｶﾅｶﾀｶﾅ"),
            ("中文\nEnglish", "中文 English"),
            ("English\n中文", "English 中文"),
            ("中文,\n中文", "中文, 中文"),
            ("한국어\n문장", "한국어 문장"),
            ("one\ntwo", "one two"),
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();

            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph");
            };

            assert_eq!(paragraph.children.len(), 1, "source: {source:?}");
            assert_eq!(
                paragraph.children[0].text.as_ref(),
                expected,
                "source: {source:?}"
            );
        }
    }

    /// The line ending dropped between CJK characters leaves no rendered
    /// character, and the characters after it still map to their source.
    #[test]
    fn selected_source_range_maps_cjk_joined_across_a_soft_break() {
        let source = "第一\n第二";
        let first = "第一".len();
        assert_eq!(selected_rendered_range(source, 0..first), Some(0..first));
        assert_eq!(
            selected_rendered_range(source, first..source.len() - 1),
            Some(first + 1..source.len())
        );
        assert_eq!(
            selected_rendered_range(source, 0..source.len() - 1),
            Some(0..source.len())
        );
    }

    /// A CommonMark hard break — two trailing spaces or a trailing backslash —
    /// renders as a newline, instead of joining the two lines.
    #[test]
    fn test_hard_break_renders_newline() {
        for source in [
            "Owner: Jane  \nPersona: assistant",
            "Owner: Jane\\\nPersona: assistant",
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();

            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph");
            };

            assert_eq!(paragraph.children.len(), 3, "source: {source:?}");
            assert_eq!(paragraph.children[0].text.as_ref(), "Owner: Jane");
            assert_eq!(paragraph.children[1].text.as_ref(), "\n");
            assert_eq!(paragraph.children[2].text.as_ref(), "Persona: assistant");
        }
    }

    #[test]
    fn yaml_frontmatter_is_disabled_by_default() {
        let source = "---\nSome text\n---";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();

        assert!(matches!(
            document.blocks[0],
            BlockNode::HorizontalRule { .. }
        ));
        let BlockNode::Heading {
            level, children, ..
        } = &document.blocks[1]
        else {
            panic!("expected setext heading");
        };
        assert_eq!(*level, 2);
        assert_eq!(children.text(), "Some text");
    }

    #[test]
    fn non_mapping_yaml_frontmatter_falls_back_to_code_block() {
        let extensions = MarkdownExtensions::default().frontmatter();
        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..NodeContext::default()
        };
        let document = parse("---\n- name: example\n---", &mut cx).unwrap();

        let BlockNode::CodeBlock(code_block) = &document.blocks[0] else {
            panic!("expected YAML code block fallback");
        };
        assert_eq!(code_block.lang().as_deref(), Some("yml"));
        assert_eq!(code_block.code().as_ref(), "- name: example");
    }

    #[test]
    fn fenced_yaml_remains_a_code_block() {
        let mut cx = NodeContext::default();
        let document = parse("```yaml\nname: example\n```", &mut cx).unwrap();

        let BlockNode::CodeBlock(code_block) = &document.blocks[0] else {
            panic!("expected fenced YAML code block");
        };
        assert_eq!(code_block.lang().as_deref(), Some("yaml"));
        assert_eq!(code_block.code().as_ref(), "name: example");
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Ticker {
        symbol: String,
    }

    fn parse_ticker_block(node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Paragraph(paragraph) = node else {
            return None;
        };
        let [Node::Text(text)] = paragraph.children.as_slice() else {
            return None;
        };
        let symbol = text.value.strip_prefix('$')?.to_string();
        let node_text = format!("${symbol}");

        Some(
            MarkdownNode::new("ticker", Ticker { symbol })
                .text(node_text)
                .markdown(cx.node_source(node).unwrap_or_default()),
        )
    }

    #[test]
    fn custom_block_parser_converts_ticker_syntax_to_custom_node() {
        let extensions = MarkdownExtensions::default().block_parser(parse_ticker_block);

        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..NodeContext::default()
        };
        let document = parse("$TSLA.US", &mut cx).unwrap();

        let BlockNode::Custom { node, .. } = &document.blocks[0] else {
            panic!("expected custom markdown node");
        };
        assert_eq!(node.name(), "ticker");
        assert_eq!(node.as_text(), "$TSLA.US");
        assert_eq!(node.as_markdown(), "$TSLA.US");
        assert_eq!(
            node.data::<Ticker>(),
            Some(&Ticker {
                symbol: "TSLA.US".to_string()
            })
        );
        assert_eq!(document.text(), "$TSLA.US\n");
        assert_eq!(document.to_markdown(), "$TSLA.US");
    }

    struct TickerPlugin {
        name: &'static str,
    }

    #[test]
    fn inline_math_is_enabled_by_default_and_respects_code_and_escapes() {
        let extensions = MarkdownExtensions::default().plugin(
            crate::text::markdown_ext::TestInlinePlugin::new("formula").parse_with(|node, _| {
                let Node::InlineMath(math) = node else {
                    return None;
                };
                assert_eq!(math.value, "x");
                Some(MarkdownNode::new("formula", ()).text("formula"))
            }),
        );
        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..Default::default()
        };
        let document = parse(r"$x$ `$code$` \$escaped\$", &mut cx).unwrap();
        assert_eq!(document.text(), "formula $code$ $escaped$\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(
            paragraph
                .children
                .iter()
                .filter(|node| node.custom.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn inline_extensions_preserve_nodes_inside_marks_and_global_source_ranges() {
        let source = "中文 **before $x^2$ after** and `$ignored$`";
        let extensions = MarkdownExtensions::default().plugin(
            crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(|node, cx| {
                let Node::InlineMath(math) = node else {
                    return None;
                };
                assert_eq!(cx.node_source(node), Some("$x^2$"));
                Some(MarkdownNode::new("formula", math.value.clone()).text("x²"))
            }),
        );
        let mut cx = NodeContext {
            offset: 50,
            markdown_extensions: extensions.into(),
            ..Default::default()
        };
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        let objects: Vec<_> = paragraph
            .children
            .iter()
            .filter_map(|node| node.custom.as_ref())
            .collect();
        assert_eq!(objects.len(), 1);
        let object = objects[0];
        let start = source.find("$x^2$").unwrap() + 50;
        assert_eq!(object.source_range(), Some(start..start + 5));
        assert_eq!(object.as_text(), "x²");
        assert_eq!(object.as_markdown(), "$x^2$");
        assert_eq!(object.accessibility_name(), "x²");
        assert_eq!(document.text(), "中文 before x² after and $ignored$\n");
        assert!(document.to_markdown().contains("**before $x^2$ after**"));
    }

    #[test]
    fn block_math_parses_as_a_block_and_falls_back_to_a_code_block() {
        // `$$` is a block fence. With only the inline construct enabled it was
        // swallowed as one long inline formula, so a block plugin matching
        // `Node::Math` never fired.
        let source = "$$\n\\sum_{i=1}^{n} i\n$$";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected a code block fallback")
        };
        assert_eq!(code.code(), "\\sum_{i=1}^{n} i");
        assert!(document.to_markdown().contains("\\sum_{i=1}^{n} i"));
    }

    fn bold_runs(paragraph: &Paragraph) -> Vec<String> {
        paragraph
            .children
            .iter()
            .flat_map(|node| {
                node.marks
                    .iter()
                    .filter(|(_, mark)| mark.bold)
                    .map(|(range, _)| node.text[range.clone()].to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn unclaimed_inline_math_parses_its_span_as_prose() {
        // Two dollar amounts pair up into an unclaimed math span. What lies
        // between them is ordinary prose: inline HTML there must still pair
        // with the tags outside the span, and emphasis inside it must render.
        let source =
            "EPS of <strong>$1.56</strong> beat the <strong>$1.50</strong> consensus, *up $2*";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(
            document.text(),
            "EPS of $1.56 beat the $1.50 consensus, up $2\n"
        );
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(bold_runs(paragraph), ["$1.56", "$1.50"]);
        assert!(paragraph.children.iter().any(|node| {
            node.marks
                .iter()
                .any(|(range, mark)| mark.italic && node.text[range.clone()] == *"up $2")
        }));
        assert!(document.to_markdown().contains("$1.56"));
    }

    /// What two dollar amounts enclose is parsed on its own, where a reference
    /// has to find the definitions of the document all the same.
    #[test]
    fn references_between_dollar_amounts_find_their_definitions() {
        let source = "Revenue rose from $5M[^1] to $10M[^Note].\n\n\
                      [^1]: Q1 report\n\
                      [^Note]: Q2 report";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        assert_eq!(
            document.text(),
            "Revenue rose from $5M1 to $10M2.\nQ1 report ↩\nQ2 report ↩\n"
        );
        assert_eq!(footnote_items(&document.blocks[1]).len(), 2);

        let source = "It cost $5 ([source][1], [b][a\\]b]) then, $10 ([Later], [not one]) now.\n\n\
                      [1]: https://example.com/1\n\
                      [a\\]b]: https://example.com/3\n\
                      [later]: <https://example.com/2> 'Later on'";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected a paragraph");
        };
        assert_eq!(
            paragraph.text(),
            "It cost $5 (source, b) then, $10 (Later, [not one]) now."
        );
        assert_eq!(
            links(paragraph),
            [
                ("source", "https://example.com/1"),
                ("b", "https://example.com/3"),
                ("Later", "https://example.com/2")
            ]
            .map(|(text, url)| (text.to_string(), url.to_string()))
        );

        let source = "It cost $5 ([the big Report]) then, $10 now.\n\n\
                      [The big  report]: https://example.com/1";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected a paragraph");
        };
        assert_eq!(
            links(paragraph),
            [(
                "the big Report".to_string(),
                "https://example.com/1".to_string()
            )]
        );
    }

    /// References read without the parser are the ones it finds with their
    /// definitions, and what it takes the parser for is left to it.
    #[test]
    fn references_between_dollar_amounts_read_as_the_parser_reads_them() {
        let definitions = "\n\n[a]: u\n\n[b.c]: u\n\n[two words]: u\n\n[one two three]: u\n\n\
                           [^x y]: u\n\n[^1]: note";
        let mut options = NodeContext::default().markdown_extensions.parse_options();
        options.constructs.math_text = false;
        let Some(Ok(defined)) = to_mdast(definitions, &options) else {
            panic!("expected definitions");
        };
        let mut labels = Labels::default();
        labels.collect(&defined, u128::MAX);
        for (literal, plain) in [
            ("$5 [x y][a], [B.c] and [^1], not [x] to $", Some(3)),
            ("$5 **up [x][A]**, `[a]` and <i>[a]</i> to $", Some(3)),
            ("$5 [x][a]\n*[a] \u{e9}* [\u{e9}][a] $", Some(3)),
            ("$5 <https://u.v/[a]> [a] $", Some(2)),
            ("$5 [x] $", Some(0)),
            ("$5 &amp; [a] $", Some(1)),
            ("$5\t[a] $", None),
            ("$5 [**x**][a] $", None),
            ("$5 [a](u) [a] $", None),
            ("$5 [a][] $", None),
            ("$5 [x][b] $", None),
            ("$5 [x [a]][a] $", None),
            ("$5 [www.a.com][a] $", None),
            ("$5 \\[a] ![a] $", None),
            ("$5 [two words] [twowords] $", None),
            ("$5 [onetwo three] [one two three] $", None),
            ("$5 [onetwothree] [ ^1] $", Some(0)),
            ("$5 [^1 ] [^1] $", None),
            ("$5 [^xy] $", None),
        ] {
            let references = plain_references(literal, &labels);
            assert_eq!(references.map(|found| found.len()), plain, "{literal}");

            let children = reparse_as_prose(&math(literal), literal, &labels, &options);
            let blocks = to_prose(&format!("{literal}{definitions}"), &options).unwrap();
            let expected = blocks[0].children().unwrap();
            match children {
                Some(children) => assert_eq!(&children, expected, "{literal}"),
                None => assert!(matches!(expected[..], [Node::Text(_)]), "{literal}"),
            }
        }

        // Shown as it is written, like any text that nests too deep.
        let deep = format!(
            "$5 {}[a]{} $",
            "*a **b ".repeat(1_000),
            " b** a*".repeat(1_000)
        );
        let children = reparse_as_prose(&math(&deep), &deep, &labels, &options).unwrap();
        assert!(matches!(&children[..], [Node::Text(text)] if text.value == deep));
    }

    fn math(literal: &str) -> Node {
        Node::InlineMath(mdast::InlineMath {
            value: String::new(),
            position: Some(Position::new(1, 1, 0, 1, 1, literal.len())),
        })
    }

    #[test]
    fn claimed_inline_math_survives_prose_flattening() {
        let extensions = MarkdownExtensions::default().plugin(
            crate::text::markdown_ext::TestInlinePlugin::new("formula").parse_with(|node, _| {
                let Node::InlineMath(math) = node else {
                    return None;
                };
                Some(MarkdownNode::new("formula", ()).text(format!("[{}]", math.value)))
            }),
        );
        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..Default::default()
        };
        let document = parse("area $x^2$ costs $5 and $10", &mut cx).unwrap();
        assert_eq!(document.text(), "area [x^2] costs [5 and ]10\n");
    }

    #[test]
    fn raw_html_off_keeps_html_as_text() {
        let source = "a <b>bold</b> <img src=\"https://example.com/x.png\"> <https://example.com>\n\n<div>block</div>";

        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(bold_runs(paragraph), ["bold"]);

        let mut cx = NodeContext {
            markdown_extensions: Arc::new(MarkdownExtensions::default().raw_html(false)),
            ..Default::default()
        };
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let text = paragraph.text();
        assert!(
            text.starts_with(r#"a <b>bold</b> <img src="https://example.com/x.png"> "#),
            "{text}"
        );
        assert!(bold_runs(paragraph).is_empty());
        assert!(paragraph.children.iter().all(|child| child.image.is_none()));
        assert!(
            paragraph
                .children
                .iter()
                .any(|child| child.marks.iter().any(|(_, mark)| mark.link.is_some())),
            "an autolink is not HTML and stays a link"
        );
        let BlockNode::Paragraph(block) = &document.blocks[1] else {
            panic!("expected the HTML block as a paragraph");
        };
        assert_eq!(block.text(), "<div>block</div>");
    }

    #[test]
    fn inline_html_formatting_tags_pair_across_siblings() {
        let source = "a <strong>b *c* <em>d</em></strong> e <b>f</b> <i>g</i> <del>h</del> <br> <strong>unclosed";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        // The space between the break and the next run is at a line start, so
        // it folds away (#3710).
        assert_eq!(document.text(), "a b c d e f g h \nunclosed\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(bold_runs(paragraph), ["b c d", "f"]);
        let marked = |predicate: fn(&TextMark) -> bool| -> Vec<String> {
            paragraph
                .children
                .iter()
                .flat_map(|node| {
                    node.marks
                        .iter()
                        .filter(|(_, mark)| predicate(mark))
                        .map(|(range, _)| node.text[range.clone()].to_string())
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        assert_eq!(marked(|mark| mark.italic), ["c", "d", "g"]);
        assert_eq!(marked(|mark| mark.strikethrough), ["h"]);
    }

    fn highlight_runs(paragraph: &Paragraph) -> Vec<(String, gpui::Hsla)> {
        paragraph
            .children
            .iter()
            .flat_map(|node| {
                node.marks
                    .iter()
                    .filter_map(|(range, mark)| {
                        mark.highlight
                            .map(|color| (node.text[range.clone()].to_string(), color))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Inline `<mark>` is paired like `<strong>` and keeps the same color
    /// rules as the block HTML path: default yellow, `color`, then
    /// `style="background-color"`.
    #[test]
    fn inline_html_mark_applies_highlight_colors() {
        let source = concat!(
            r#"Plain <mark>highlighted</mark> text and "#,
            r##"<mark data_id="1" color="#ff000059">red</mark> and "##,
            r#"<mark style="background-color: #336699">hex</mark>."#
        );
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(document.text(), "Plain highlighted text and red and hex.\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(
            highlight_runs(paragraph),
            [
                ("highlighted".into(), gpui::rgb(0xfef08a).into()),
                (
                    "red".into(),
                    gpui::Rgba::try_from("#ff000059").unwrap().into()
                ),
                (
                    "hex".into(),
                    gpui::Rgba::try_from("#336699").unwrap().into()
                ),
            ]
        );
    }

    /// `<q>` is drawn in quotation marks, single ones when nested, in a
    /// Markdown paragraph and in an HTML block alike (#4425).
    #[test]
    fn q_is_drawn_in_quotation_marks() {
        let source = concat!(
            "A <q>quotation</q> in a line, and one <q>with a <q>quotation</q> in it</q>, ",
            "<strong><q>bold</q></strong>.\n\n",
            "<p>A <q>quotation</q> and <q>a <q>nested</q> one</q>.</p>\n"
        );
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(
            document.text(),
            "A \u{201C}quotation\u{201D} in a line, and one \u{201C}with a \u{2018}quotation\u{2019} in it\u{201D}, \u{201C}bold\u{201D}.\n\
             A \u{201C}quotation\u{201D} and \u{201C}a \u{2018}nested\u{2019} one\u{201D}.\n\n"
        );
    }

    /// Inline `<code>`, `<kbd>`, `<a href>`, `<ins>` and `<var>` get the same
    /// marks as their Markdown equivalents instead of staying plain text.
    #[test]
    fn inline_html_code_link_and_underline_tags_are_marked() {
        let source = concat!(
            "<kbd>K</kbd> <code>C</code> <samp>S</samp> <tt>T</tt> ",
            r#"<a href="https://example.com" title="E">L</a> <a>N</a> "#,
            "<ins>I</ins> <var>V</var>"
        );
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(document.text(), "K C S T L N I V\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        let marked = |pick: fn(&TextMark) -> bool| {
            paragraph
                .children
                .iter()
                .flat_map(|node| {
                    node.marks
                        .iter()
                        .filter(|(_, mark)| pick(mark))
                        .map(|(range, _)| node.text[range.clone()].to_string())
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(|mark| mark.code), ["K", "C", "S", "T"]);
        assert_eq!(marked(|mark| mark.link.is_some()), ["L"]);
        assert_eq!(marked(|mark| mark.underline), ["I"]);
        assert_eq!(marked(|mark| mark.italic), ["V"]);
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
    fn markdown_inline_superscript_marks_the_digit() {
        let source = "mc<sup>2</sup>";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(document.text(), "mc2\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph");
        };
        assert_eq!(script_runs(paragraph, TextScript::Super), ["2"]);
    }

    #[test]
    fn markdown_inline_subscript_marks_the_digit() {
        let source = "H<sub>2</sub>O";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(document.text(), "H2O\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph");
        };
        assert_eq!(script_runs(paragraph, TextScript::Sub), ["2"]);
    }

    #[test]
    fn markdown_nested_subscript_wins_over_superscript() {
        let source = "<sup><sub>x</sub></sup>";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected one paragraph");
        };
        assert_eq!(script_runs(paragraph, TextScript::Sub), ["x"]);
        assert!(script_runs(paragraph, TextScript::Super).is_empty());
    }

    #[test]
    fn markdown_inline_superscript_inside_bold_stays_bold() {
        let source = "**x<sup>2</sup>**";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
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

    /// The attributes of an inline `<a>` hold character references, as the ones
    /// of block HTML do; one without its semicolon is part of the URL.
    #[test]
    fn inline_html_link_attributes_are_decoded() {
        let source = concat!(
            r#"<a href="https://example.com/?a=1&amp;b=2&copy=3" title="Q&#38;A">L</a> "#,
            "[M](https://example.com/?a=1&amp;b=2)"
        );
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(
            links(paragraph),
            [
                ("L", "https://example.com/?a=1&b=2&copy=3"),
                ("M", "https://example.com/?a=1&b=2"),
            ]
            .map(|(text, url)| (text.to_string(), url.to_string()))
        );
        let titles: Vec<_> = paragraph
            .children
            .iter()
            .flat_map(|node| node.marks.iter())
            .filter_map(|(_, mark)| mark.link.as_ref()?.title.clone())
            .collect();
        assert_eq!(titles, ["Q&A"]);
    }

    /// Each linked run of `paragraph` and the URL it links to.
    fn links(paragraph: &Paragraph) -> Vec<(String, String)> {
        paragraph
            .children
            .iter()
            .flat_map(|node| {
                node.marks
                    .iter()
                    .filter_map(|(range, mark)| {
                        let link = mark.link.as_ref()?;
                        Some((node.text[range.clone()].to_string(), link.url.to_string()))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The blocks of each footnote, when `block` is the footnote list.
    fn footnote_items(block: &BlockNode) -> Vec<&[BlockNode]> {
        let BlockNode::List {
            children,
            ordered: true,
            start: Some(1),
            span: None,
        } = block
        else {
            panic!("expected the footnote list, got {block:#?}");
        };
        children
            .iter()
            .map(|item| match item {
                BlockNode::ListItem { children, .. } => children.as_slice(),
                _ => panic!("expected a list item, got {item:#?}"),
            })
            .collect()
    }

    #[test]
    fn footnotes_are_numbered_by_first_reference_and_listed_at_the_end() {
        let source = "A sentence with a footnote[^note], another one[^2], and the first again[^note].\n\n\
                      [^note]: The first footnote.\n\
                      [^2]: The second footnote.\n\n\
                      The text goes on after the definitions.";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        assert_eq!(
            document.text(),
            "A sentence with a footnote1, another one2, and the first again1.\n\
             The text goes on after the definitions.\n\
             The first footnote. ↩ ↩2\n\
             The second footnote. ↩\n"
        );
        let [BlockNode::Paragraph(body), BlockNode::Paragraph(_), list] =
            document.blocks.as_slice()
        else {
            panic!("expected two paragraphs and the footnotes");
        };
        assert_eq!(
            links(body),
            [("1", "#fn-1"), ("2", "#fn-2"), ("1", "#fn-1")].map(|(a, b)| (a.into(), b.into()))
        );
        assert_eq!(script_runs(body, TextScript::Super), ["1", "2", "1"]);

        let [
            [BlockNode::Paragraph(first)],
            [BlockNode::Paragraph(second)],
        ] = footnote_items(list).as_slice()
        else {
            panic!("expected two footnotes of a paragraph each");
        };
        assert_eq!(
            links(first),
            [("↩", "#fnref-1"), ("↩", "#fnref-1-2"), ("2", "#fnref-1-2")]
                .map(|(a, b)| (a.into(), b.into()))
        );
        assert_eq!(script_runs(first, TextScript::Super), ["2"]);
        assert_eq!(links(second), [("↩".into(), "#fnref-2".into())]);
    }

    #[test]
    fn footnotes_never_referenced_are_left_out_and_undefined_references_kept() {
        let source = "Defined[^a] and undefined[^x].\n\n[^a]: Used.\n\n[^b]: Never referenced.";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        assert_eq!(document.text(), "Defined1 and undefined[^x].\nUsed. ↩\n");
        assert_eq!(footnote_items(&document.blocks[1]).len(), 1);
    }

    #[test]
    fn a_footnote_referenced_only_from_another_is_numbered_after_it() {
        let source = "First[^a], then[^b].\n\n[^b]: B cites[^c].\n\n[^a]: A.\n\n[^c]: C.";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        assert_eq!(document.text(), "First1, then2.\nA. ↩\nB cites3. ↩\nC. ↩\n");
    }

    #[test]
    fn a_later_footnote_referring_back_adds_a_back_link_to_an_earlier_one() {
        let source = "Text[^a] and[^b].\n\n[^a]: A.\n\n[^b]: B, see[^a].";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        assert_eq!(document.text(), "Text1 and2.\nA. ↩ ↩2\nB, see1. ↩\n");
    }

    #[test]
    fn footnotes_defined_inside_a_container_are_gathered_too() {
        let source =
            "Quoted[^q] and listed[^l].\n\n> [^q]: In a quote.\n\n- item\n\n  [^l]: In a list.";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let items = footnote_items(document.blocks.last().unwrap());
        assert_eq!(items.len(), 2);
        assert_eq!(
            document.text(),
            "Quoted1 and listed2.\nitem\nIn a quote. ↩\nIn a list. ↩\n"
        );
    }

    #[test]
    fn back_links_of_a_footnote_ending_in_a_code_block_take_a_paragraph_of_their_own() {
        let source = "Run it[^run].\n\n[^run]: Like this:\n\n    ```\n    cargo run\n    ```";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let [
            [
                BlockNode::Paragraph(_),
                BlockNode::CodeBlock(_),
                BlockNode::Paragraph(back),
            ],
        ] = footnote_items(&document.blocks[1]).as_slice()
        else {
            panic!("expected the text, the code and the back link");
        };
        assert_eq!(back.text(), "↩");
        assert_eq!(links(back), [("↩".into(), "#fnref-1".into())]);
    }

    #[test]
    fn footnote_links_name_where_their_targets_were_written() {
        let source = "One[^n] two[^n].\n\n[^n]: Note.";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let target = |url| document.footnote_target(url);
        assert_eq!(target("#fn-1"), Some(18..29));
        assert_eq!(&source[18..29], "[^n]: Note.");
        assert_eq!(target("#fnref-1"), Some(3..7));
        assert_eq!(target("#fnref-1-2"), Some(11..15));
        assert_eq!(target("#fn-2"), None);
        assert_eq!(target("fn-1"), None);
        assert!(document.parses_whole());

        let plain = parse("No footnotes[^here].", &mut NodeContext::default()).unwrap();
        assert!(!plain.parses_whole());
    }

    #[test]
    fn unclaimed_inline_math_keeps_its_literal_source() {
        // Math parsing is on by default, so prose that merely contains dollar
        // signs parses as a math node. With no plugin to render it, the text
        // must survive display and a Markdown round trip untouched.
        let source = "spent $5 and $10 today";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(document.text(), "spent $5 and $10 today\n");
        assert!(document.to_markdown().contains("spent $5 and $10 today"));
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert!(paragraph.children.iter().all(|node| node.custom.is_none()));
    }

    #[test]
    fn inline_object_markdown_roundtrip_preserves_nested_emphasis() {
        for source in [
            "*before $x$ after*",
            "*before **$x$** after*",
            "**before *$x$* after**",
        ] {
            let mut cx = NodeContext {
                markdown_extensions: MarkdownExtensions::default()
                    .plugin(
                        crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(
                            |node, _| match node {
                                Node::InlineMath(math) => {
                                    Some(MarkdownNode::new("math", ()).text(math.value.clone()))
                                }
                                _ => None,
                            },
                        ),
                    )
                    .into(),
                ..Default::default()
            };
            let original = parse(source, &mut cx).unwrap();
            let markdown = original.to_markdown();
            let reparsed = parse(&markdown, &mut cx).unwrap();
            let BlockNode::Paragraph(before) = &original.blocks[0] else {
                panic!()
            };
            let BlockNode::Paragraph(after) = &reparsed.blocks[0] else {
                panic!()
            };
            let before_object = before
                .children
                .iter()
                .find(|node| node.custom.is_some())
                .unwrap();
            let after_object = after
                .children
                .iter()
                .find(|node| node.custom.is_some())
                .unwrap();
            assert_eq!(before.text(), after.text(), "{source} -> {markdown}");
            assert_eq!(
                before_object.marks, after_object.marks,
                "{source} -> {markdown}"
            );
        }
    }

    #[test]
    fn inline_parser_without_metadata_falls_back_to_original_source() {
        let mut cx = NodeContext {
            markdown_extensions: MarkdownExtensions::default()
                .plugin(
                    crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(
                        |node, _| {
                            matches!(node, Node::InlineCode(_))
                                .then(|| MarkdownNode::new("opaque", ()))
                        },
                    ),
                )
                .into(),
            ..Default::default()
        };
        let document = parse("`原子`", &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        let node = paragraph.children[0].custom.as_ref().unwrap();
        assert_eq!(node.as_text(), "`原子`");
        assert_eq!(node.as_markdown(), "`原子`");
        assert_eq!(node.accessibility_name(), "`原子`");
    }

    impl TickerPlugin {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    impl MarkdownPlugin for TickerPlugin {
        fn is_block(&self) -> bool {
            true
        }

        fn name(&self) -> &str {
            self.name
        }

        fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
            parse_ticker_block(node, cx)
        }

        fn render(
            &self,
            node: &MarkdownNode,
            _window: &mut gpui::Window,
            _cx: &mut gpui::App,
        ) -> impl gpui::IntoElement {
            gpui::div().child(node.as_text().to_string())
        }
    }

    #[test]
    fn custom_block_plugin_registers_parser_and_renderer() {
        let extensions = MarkdownExtensions::default().plugin(TickerPlugin::new("ticker"));

        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..NodeContext::default()
        };
        let document = parse("$TSLA.US", &mut cx).unwrap();

        let BlockNode::Custom { node, .. } = &document.blocks[0] else {
            panic!("expected custom markdown node");
        };
        assert_eq!(node.name(), "ticker");
        assert_eq!(
            node.data::<Ticker>(),
            Some(&Ticker {
                symbol: "TSLA.US".to_string()
            })
        );
    }
}
