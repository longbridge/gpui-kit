//! HTML5 markup minifier.
//!
//! This is a fork of the `html5minify` crate.
//! https://github.com/martingallagher/html5minify

use std::{cell::RefCell, io, rc::Rc, str};

use html5ever::{
    Attribute, ParseOpts, QualName, parse_document,
    tendril::{Tendril, TendrilSink, fmt::UTF8},
};
use markup5ever_rcdom::{Node, NodeData, RcDom};

/// Defines the minify trait.
#[allow(dead_code)]
pub(crate) trait Minify {
    /// Minifies the source returning the minified HTML5.
    ///
    /// # Errors
    ///
    /// Will return `Err` if unable to read from the input reader or unable to
    /// write to the output writer.
    fn minify(&self) -> Result<Vec<u8>, io::Error>;
}

/// Minifies the HTML input to the destination writer.
/// Outputs HTML5; non-HTML5 input will be transformed to HTML5.
///
/// # Errors
///
/// Will return `Err` if unable to read from the input reader or unable to write
/// to the output writer.
#[inline]
#[allow(dead_code)]
pub(crate) fn minify<R: io::Read, W: io::Write>(mut r: &mut R, w: &mut W) -> io::Result<()> {
    Minifier::new(w).minify(&mut r)
}

impl<T> Minify for T
where
    T: AsRef<[u8]>,
{
    #[inline]
    fn minify(&self) -> Result<Vec<u8>, io::Error> {
        let mut minified = vec![];

        minify(&mut self.as_ref(), &mut minified)?;

        Ok(minified)
    }
}

/// Minifier implementation for `io::Write`.
#[allow(clippy::struct_excessive_bools)]
pub struct Minifier<'a, W: io::Write> {
    w: &'a mut W,
    omit_doctype: bool,
    collapse_whitespace: bool,
    preserve_comments: bool,
    preceding_whitespace: bool,
}

/// Holds node positional context.
struct Context<'a> {
    parent: &'a Node,
    parent_context: Option<&'a Context<'a>>,
    left: Option<&'a [Rc<Node>]>,
    right: Option<&'a [Rc<Node>]>,
}

impl<'a> Context<'a> {
    /// Determine whether to trim whitespace.
    /// Uses naive HTML5 whitespace collapsing rules.
    fn trim(&self, preceding_whitespace: bool) -> (bool, bool) {
        (preceding_whitespace || self.trim_left(), self.trim_right())
    }

    fn trim_left(&self) -> bool {
        self.left.map_or_else(
            || is_block_element(self.parent) || self.parent_trim_left(),
            |siblings| {
                siblings
                    .iter()
                    .rev()
                    .find_map(|node| match &node.data {
                        // A space the text ends with is already accounted
                        // for by `preceding_whitespace`.
                        NodeData::Text { contents } => (!is_whitespace(contents)).then_some(false),
                        _ => Self::is_block_element(node),
                    })
                    .unwrap_or_else(|| self.parent_trim_left())
            },
        )
    }

    fn parent_trim_left(&self) -> bool {
        self.parent_context.map_or(true, Context::trim_left)
    }

    fn trim_right(&self) -> bool {
        self.right
            .into_iter()
            .flatten()
            .find_map(|node| match &node.data {
                // Of two spaces in a row, the later one stays.
                NodeData::Text { contents } => contents
                    .borrow()
                    .chars()
                    .next()
                    .map(|first| first.is_ascii_whitespace()),
                _ => Self::is_block_element(node),
            })
            .unwrap_or_else(|| {
                // The last text of an inline element goes on into what
                // follows the element.
                is_block_element(self.parent) || self.parent_context.is_none_or(Context::trim_right)
            })
    }

    fn is_block_element(node: &Rc<Node>) -> Option<bool> {
        if let NodeData::Element { name, .. } = &node.data {
            Some(is_block_element_name(name.local.as_ref()))
        } else {
            None
        }
    }

    /// Whether the parent keeps its whitespace, or an element above it does:
    /// text in `<pre><code>` keeps its whitespace as well.
    fn preserves_whitespace(&self) -> bool {
        matches!(&self.parent.data, NodeData::Element { name, .. } if preserve_whitespace(name.local.as_ref()))
            || self
                .parent_context
                .is_some_and(Context::preserves_whitespace)
    }
}

impl<'a, W> Minifier<'a, W>
where
    W: io::Write,
{
    /// Creates a new `Minifier` instance.
    #[inline]
    pub fn new(w: &'a mut W) -> Self {
        Self {
            w,
            omit_doctype: false,
            collapse_whitespace: true,
            preserve_comments: false,
            preceding_whitespace: false,
        }
    }

    /// Collapse whitespace between elements and in text when whitespace isn't preserved by default.
    /// Enabled by default.
    #[inline]
    #[allow(dead_code)]
    pub fn collapse_whitespace(&mut self, collapse: bool) -> &mut Self {
        self.collapse_whitespace = collapse;
        self
    }

    /// Omit writing the HTML5 doctype.
    /// Disabled by default.
    #[inline]
    #[allow(dead_code)]
    pub fn omit_doctype(&mut self, omit: bool) -> &mut Self {
        self.omit_doctype = omit;
        self
    }

    /// Preserve HTML comments.
    /// Disabled by default.
    #[inline]
    #[allow(dead_code)]
    pub fn preserve_comments(&mut self, preserve: bool) -> &mut Self {
        self.preserve_comments = preserve;
        self
    }

    /// Minifies the given reader input.
    ///
    /// # Errors
    ///
    /// Will return `Err` if unable to write to the output writer.
    #[inline]
    #[allow(dead_code)]
    pub fn minify<R: io::Read>(&mut self, mut r: &mut R) -> io::Result<()> {
        let dom = parse_document(RcDom::default(), ParseOpts::default())
            .from_utf8()
            .read_from(&mut r)?;

        if !self.omit_doctype {
            self.w.write_all(b"<!doctype html>")?;
        }

        self.minify_node(&None, &dom.document)
    }

    fn minify_node<'b>(&mut self, ctx: &'b Option<Context>, node: &'b Node) -> io::Result<()> {
        match &node.data {
            NodeData::Text { contents } => {
                // Check if whitespace collapsing disabled
                let contents = contents.borrow();
                let contents = contents.as_ref();

                if !self.collapse_whitespace {
                    return self.w.write_all(contents.as_bytes());
                }

                // Check if parent is whitespace preserving element or contains code (<script>, <style>)
                let (parent_preserves_whitespace, contains_code) =
                    ctx.as_ref().map_or((false, false), |ctx| {
                        if let NodeData::Element { name, .. } = &ctx.parent.data {
                            let name = name.local.as_ref();

                            (preserve_whitespace(name), contains_code(name))
                        } else {
                            (false, false)
                        }
                    });
                let skip_collapse_whitespace =
                    ctx.as_ref().is_some_and(Context::preserves_whitespace);

                if skip_collapse_whitespace {
                    // The parser drops a line feed right after `<pre>` or
                    // `<textarea>`, so one that starts the text needs another
                    // in front of it to survive the next parse. Comments
                    // before it are left out, so they do not count. A line
                    // feed after a nested start tag, as in `<pre><code>`, is
                    // kept by the parser and needs nothing.
                    let first = parent_preserves_whitespace
                        && ctx.as_ref().is_some_and(|ctx| {
                            ctx.left.is_none_or(|left| {
                                !self.preserve_comments
                                    && left
                                        .iter()
                                        .all(|node| matches!(node.data, NodeData::Comment { .. }))
                            })
                        });
                    if first && contents.starts_with('\n') {
                        self.w.write_all(b"\n")?;
                    }
                    // The text is decoded: `&lt;b&gt;` is `<b>` here, and
                    // would come back as markup if written as it is.
                    return self.write(contents.as_bytes(), reserved_entity);
                }

                if contains_code {
                    return self
                        .w
                        .write_all(contents.trim_matches(is_ascii_whitespace).as_bytes());
                }

                // Early exit if empty to forego expensive trim logic
                if contents.is_empty() {
                    return io::Result::Ok(());
                }

                let (trim_left, trim_right) = ctx
                    .as_ref()
                    .map_or((true, true), |ctx| ctx.trim(self.preceding_whitespace));
                let contents = match (trim_left, trim_right) {
                    (true, true) => contents.trim_matches(is_ascii_whitespace),
                    (true, false) => contents.trim_start_matches(is_ascii_whitespace),
                    (false, true) => contents.trim_end_matches(is_ascii_whitespace),
                    _ => contents,
                };

                // Second empty check after trimming whitespace
                if !contents.is_empty() {
                    // replace \n, \r to ' '
                    let contents = contents
                        .bytes()
                        .map(|c| if matches!(c, b'\n' | b'\r') { b' ' } else { c })
                        .collect::<Vec<u8>>();

                    self.write_collapse_whitespace(&contents, reserved_entity, None)?;

                    self.preceding_whitespace = !trim_right
                        && contents
                            .iter()
                            .last()
                            .map_or(false, u8::is_ascii_whitespace);
                }

                Ok(())
            }

            NodeData::Comment { contents } if self.preserve_comments => {
                self.w.write_all(b"<!--")?;
                self.w.write_all(contents.as_bytes())?;
                self.w.write_all(b"-->")
            }

            NodeData::Document => self.minify_children(ctx, node),

            NodeData::Element { name, attrs, .. } => {
                let attrs = attrs.borrow();
                let tag = name.local.as_ref();

                if is_self_closing(tag) {
                    if tag == "img" && attrs.iter().any(|attr| &*attr.name.local == "src") {
                        self.preceding_whitespace = false;
                    }
                    return self.write_start_tag(name, &attrs);
                }

                let (omit_start_tag, omit_end_tag) =
                    self.omit_tags(ctx, node, tag, attrs.is_empty());

                if !omit_start_tag {
                    self.write_start_tag(name, &attrs)?;
                }

                self.minify_children(ctx, node)?;

                if !omit_end_tag {
                    self.write_end_tag(name)?;
                }

                Ok(())
            }

            _ => Ok(()),
        }
    }

    fn next_is_comment<'b, I>(&self, v: I) -> bool
    where
        I: IntoIterator<Item = &'b Rc<Node>>,
    {
        v.into_iter()
            .find_map(|node| match &node.data {
                NodeData::Text { contents } => {
                    if self.collapse_whitespace && is_whitespace(contents) {
                        // Blocks of whitespace are skipped
                        None
                    } else {
                        Some(false)
                    }
                }
                NodeData::Comment { .. } => Some(self.preserve_comments),
                _ => Some(false),
            })
            .unwrap_or(false)
    }

    /// Whether the end tag of a `<p>` may be omitted: the HTML spec allows it
    /// when the paragraph is followed by one of its block elements, or when
    /// nothing is left in the parent element and the parent is not one of the
    /// elements the parser closes the paragraph out of. Text or a preserved
    /// comment in between is content that an omitted tag would move inside
    /// the paragraph, so it keeps the end tag; whitespace text and comments
    /// the minifier drops do not.
    fn p_end_tag_may_be_omitted(&self, ctx: &Context) -> bool {
        ctx.right
            .and_then(|siblings| {
                siblings.iter().find_map(|node| match &node.data {
                    NodeData::Text { contents } => {
                        if is_whitespace(contents) {
                            None
                        } else {
                            Some(false)
                        }
                    }
                    NodeData::Comment { .. } if !self.preserve_comments => None,
                    NodeData::Element { name, .. } => Some(matches!(
                        name.local.as_ref().to_ascii_lowercase().as_str(),
                        "address"
                            | "article"
                            | "aside"
                            | "blockquote"
                            | "div"
                            | "dl"
                            | "fieldset"
                            | "footer"
                            | "form"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "header"
                            | "hr"
                            | "menu"
                            | "nav"
                            | "ol"
                            | "p"
                            | "pre"
                            | "section"
                            | "table"
                            | "ul"
                    )),
                    _ => Some(false),
                })
            })
            .unwrap_or_else(|| p_parent_allows_end_tag_omission(ctx.parent))
    }

    /// Whether the end tag of `name` may be omitted, given what follows it.
    ///
    /// The HTML spec allows omission only in the situations each element
    /// lists; dropping the tag when anything else follows moves that content
    /// inside the element. Text, a preserved comment, or an element the rule
    /// does not name keeps the tag, while whitespace text and comments the
    /// minifier drops do not count.
    fn end_tag_may_be_omitted(&self, name: &str, right: Option<&[Rc<Node>]>) -> bool {
        // Obsolete elements whose end tag is always omittable.
        if matches!(name, "basefont" | "frame" | "isindex") {
            return true;
        }

        if name == "colgroup" {
            // Omitted only when the <colgroup> is not immediately followed by
            // a space character or a comment.
            return match right.and_then(|siblings| siblings.first()) {
                Some(node) => match &node.data {
                    NodeData::Comment { .. } => !self.preserve_comments,
                    NodeData::Text { contents } => !contents.borrow().starts_with(' '),
                    _ => true,
                },
                None => true,
            };
        }

        let next = right
            .into_iter()
            .flatten()
            .find_map(|node| match &node.data {
                NodeData::Text { contents } => {
                    (!is_whitespace(contents)).then_some(FollowedBy::Content)
                }
                NodeData::Comment { .. } => self.preserve_comments.then_some(FollowedBy::Content),
                NodeData::Element { name, .. } => Some(FollowedBy::Element(name.local.as_ref())),
                _ => Some(FollowedBy::Content),
            })
            .unwrap_or(FollowedBy::Nothing);

        let next = match next {
            FollowedBy::Nothing => None,
            FollowedBy::Element(name) => Some(name.to_ascii_lowercase()),
            FollowedBy::Content => return false,
        };
        let next = next.as_deref();

        match name {
            "li" => next.is_none_or(|next| next == "li"),
            "dt" => matches!(next, Some("dt" | "dd")),
            "dd" => next.is_none_or(|next| matches!(next, "dd" | "dt")),
            "option" => next.is_none_or(|next| matches!(next, "option" | "optgroup")),
            "td" | "th" => next.is_none_or(|next| matches!(next, "td" | "th")),
            "tr" => next.is_none_or(|next| next == "tr"),
            "thead" => matches!(next, Some("tbody" | "tfoot")),
            "tbody" => next.is_none_or(|next| matches!(next, "tbody" | "tfoot")),
            "tfoot" => next.is_none(),
            _ => false,
        }
    }

    fn is_whitespace(&self, s: &RefCell<Tendril<UTF8>>) -> Option<bool> {
        if self.collapse_whitespace && is_whitespace(s) {
            None
        } else {
            Some(
                !s.borrow()
                    .as_bytes()
                    .iter()
                    .next()
                    .map_or(false, u8::is_ascii_whitespace),
            )
        }
    }

    /// Determines if start and end tags can be omitted.
    /// Whitespace rules are ignored if `collapse_whitespace` is enabled.
    #[allow(clippy::too_many_lines)]
    fn omit_tags(
        &self,
        ctx: &Option<Context>,
        node: &Node,
        name: &str,
        empty_attributes: bool,
    ) -> (bool, bool) {
        ctx.as_ref().map_or((false, false), |ctx| match name {
            "html" => {
                // The end tag may be omitted if the <html> element is not immediately followed by a comment.
                let omit_end = ctx.right.map_or(true, |right| !self.next_is_comment(right));
                // The start tag may be omitted if the first thing inside the <html> element is not a comment.
                let omit_start =
                    empty_attributes && omit_end && !self.next_is_comment(&*node.children.borrow());

                (omit_start, omit_end)
            }
            "head" => {
                // The end tag may be omitted if the first thing following the <head> element is not a space character or a comment.
                let omit_end = ctx.right.map_or(true, |right| {
                    right
                        .iter()
                        .find_map(|node| match &node.data {
                            NodeData::Text { contents } => self.is_whitespace(contents),
                            NodeData::Comment { .. } => {
                                if self.preserve_comments {
                                    Some(false)
                                } else {
                                    None
                                }
                            }
                            _ => Some(true),
                        })
                        .unwrap_or(true)
                });
                // The start tag may be omitted if the first thing inside the <head> element is an element.
                let omit_start = empty_attributes
                    && omit_end
                    && node
                        .children
                        .borrow()
                        .iter()
                        .find_map(|node| match &node.data {
                            NodeData::Text { contents } => self.is_whitespace(contents),
                            NodeData::Element { .. } => Some(true),
                            NodeData::Comment { .. } => {
                                if self.preserve_comments {
                                    Some(false)
                                } else {
                                    None
                                }
                            }
                            _ => Some(false),
                        })
                        .unwrap_or(true);

                (omit_start, omit_end)
            }
            "body" => {
                // The start tag may be omitted if the first thing inside it is not a space character, comment, <script> element or <style> element.
                let omit_start = empty_attributes
                    && node
                        .children
                        .borrow()
                        .iter()
                        .find_map(|node| match &node.data {
                            NodeData::Text { contents } => self.is_whitespace(contents),
                            NodeData::Element { name, .. } => {
                                Some(!matches!(name.local.as_ref(), "script" | "style"))
                            }
                            NodeData::Comment { .. } => {
                                if self.preserve_comments {
                                    Some(false)
                                } else {
                                    None
                                }
                            }
                            _ => Some(true),
                        })
                        .unwrap_or(true);
                // The end tag may be omitted if the <body> element has contents or has a start tag, and is not immediately followed by a comment.
                let omit_end = ctx.right.map_or(true, |right| !self.next_is_comment(right));

                (omit_start && omit_end, omit_end)
            }
            "p" => (false, self.p_end_tag_may_be_omitted(ctx)),
            _ => (false, self.end_tag_may_be_omitted(name, ctx.right)),
        })
    }

    #[allow(clippy::needless_pass_by_value)]
    fn minify_children(&mut self, ctx: &Option<Context>, node: &Node) -> io::Result<()> {
        let children = node.children.borrow();
        let l = children.len();

        children.iter().enumerate().try_for_each(|(i, child)| {
            if self.preceding_whitespace && is_block_element(child) {
                self.preceding_whitespace = false;
            }

            self.minify_node(
                &Some(Context {
                    parent: node,
                    parent_context: ctx.as_ref(),
                    left: if i > 0 { Some(&children[..i]) } else { None },
                    right: if i + 1 < l {
                        Some(&children[i + 1..])
                    } else {
                        None
                    },
                }),
                child,
            )
        })
    }

    fn write_qualified_name(&mut self, name: &QualName) -> io::Result<()> {
        if let Some(prefix) = &name.prefix {
            self.w
                .write_all(prefix.as_ref().to_ascii_lowercase().as_bytes())?;
            self.w.write_all(b":")?;
        }

        self.w
            .write_all(name.local.as_ref().to_ascii_lowercase().as_bytes())
    }

    fn write_start_tag(&mut self, name: &QualName, attrs: &[Attribute]) -> io::Result<()> {
        self.w.write_all(b"<")?;
        self.write_qualified_name(name)?;

        attrs
            .iter()
            .try_for_each(|attr| self.write_attribute(attr))?;

        self.w.write_all(b">")
    }

    fn write_end_tag(&mut self, name: &QualName) -> io::Result<()> {
        self.w.write_all(b"</")?;
        self.write_qualified_name(name)?;
        self.w.write_all(b">")
    }

    fn write_attribute(&mut self, attr: &Attribute) -> io::Result<()> {
        self.w.write_all(b" ")?;
        self.write_qualified_name(&attr.name)?;

        let value = attr.value.as_ref();
        // Alternative text and tooltips are read back as strings. Keep their
        // spaces and line breaks through the second HTML parse.
        let collapse = self.collapse_whitespace && !matches!(&*attr.name.local, "alt" | "title");
        let value = if collapse {
            value.trim_matches(is_ascii_whitespace)
        } else {
            value
        };

        if value.is_empty() {
            return io::Result::Ok(());
        }

        self.w.write_all(b"=")?;

        let b = value.as_bytes();
        let (unquoted, double, _) =
            b.iter()
                .fold((true, false, false), |(unquoted, double, single), &c| {
                    let (double, single) = (double || c == b'"', single || c == b'\'');
                    let unquoted =
                        unquoted && !double && !single && c != b'=' && !c.is_ascii_whitespace();

                    (unquoted, double, single)
                });

        if unquoted {
            // The value is written without quotes, so the characters that
            // would end it or start a character reference must be escaped.
            self.write(b, reserved_entity)
        } else if double {
            self.write_attribute_value(b, b"'", reserved_entity_with_apos, collapse)
        } else {
            self.write_attribute_value(b, b"\"", reserved_entity, collapse)
        }
    }

    fn write_attribute_value<T: AsRef<[u8]>>(
        &mut self,
        v: T,
        quote: &[u8],
        f: EntityFn,
        collapse: bool,
    ) -> io::Result<()> {
        self.w.write_all(quote)?;

        let b = v.as_ref();

        if collapse {
            self.write_collapse_whitespace(b, f, Some(false))
        } else {
            self.write(b, f)
        }?;

        self.w.write_all(quote)
    }

    /// Efficiently writes blocks of content, e.g. a string with no collapsed
    /// whitespace would result in a single write.
    fn write_collapse_whitespace(
        &mut self,
        b: &[u8],
        f: EntityFn,
        preceding_whitespace: Option<bool>,
    ) -> io::Result<()> {
        b.iter()
            .enumerate()
            .try_fold(
                (0, preceding_whitespace.unwrap_or(self.preceding_whitespace)),
                |(pos, preceding_whitespace), (i, &c)| {
                    let is_whitespace = c.is_ascii_whitespace();

                    Ok(if is_whitespace && preceding_whitespace {
                        if i != pos {
                            self.write(&b[pos..i], f)?;
                        }

                        // ASCII whitespace = 1 byte
                        (i + 1, true)
                    } else {
                        (pos, is_whitespace)
                    })
                },
            )
            .and_then(|(pos, _)| {
                if pos < b.len() {
                    self.write(&b[pos..], f)?;
                }

                Ok(())
            })
    }

    fn write(&mut self, b: &[u8], f: EntityFn) -> io::Result<()> {
        b.iter()
            .enumerate()
            .try_fold(0, |pos, (i, &c)| {
                Ok(if let Some(entity) = f(c) {
                    self.w.write_all(&b[pos..i])?;
                    self.w.write_all(entity)?;

                    // Reserved characters are 1 byte
                    i + 1
                } else {
                    pos
                })
            })
            .and_then(|pos| {
                if pos < b.len() {
                    self.w.write_all(&b[pos..])?;
                }

                Ok(())
            })
    }
}

type EntityFn = fn(u8) -> Option<&'static [u8]>;

const fn reserved_entity(v: u8) -> Option<&'static [u8]> {
    match v {
        b'<' => Some(b"&lt;"),
        b'>' => Some(b"&gt;"),
        b'&' => Some(b"&#38;"),
        _ => None,
    }
}

const fn reserved_entity_with_apos(v: u8) -> Option<&'static [u8]> {
    if v == b'\'' {
        Some(b"&#39;")
    } else {
        reserved_entity(v)
    }
}

fn is_whitespace(s: &RefCell<Tendril<UTF8>>) -> bool {
    s.borrow().as_bytes().iter().all(u8::is_ascii_whitespace)
}

fn is_block_element_name(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "br"
            | "details"
            | "dialog"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "li"
            | "link"
            | "main"
            | "meta"
            | "nav"
            | "ol"
            | "option"
            | "p"
            | "pre"
            | "script"
            | "section"
            | "source"
            | "table"
            | "td"
            | "th"
            | "title"
            | "tr"
            | "ul"
    )
}

fn is_block_element(node: &Node) -> bool {
    match &node.data {
        NodeData::Element { name, .. } => is_block_element_name(name.local.as_ref()),
        NodeData::Document => true,
        _ => false,
    }
}

#[allow(clippy::missing_const_for_fn)]
fn is_ascii_whitespace(c: char) -> bool {
    c.is_ascii_whitespace()
}

/// Whether a `<p>` that ends `parent` may omit its end tag there.
///
/// The HTML spec allows the omission only when the parent is not one of the
/// elements the parser closes the paragraph out of, such as `<a>`, where
/// `<a><p>A</a>` moves the paragraph out of the link, and not an autonomous
/// custom element.
fn p_parent_allows_end_tag_omission(parent: &Node) -> bool {
    let NodeData::Element { name, .. } = &parent.data else {
        return true;
    };

    let name = name.local.as_ref().to_ascii_lowercase();

    !name.contains('-')
        && !matches!(
            name.as_str(),
            "a" | "audio" | "del" | "ins" | "map" | "noscript" | "video"
        )
}

fn preserve_whitespace(name: &str) -> bool {
    matches!(name, "pre" | "textarea")
}

fn contains_code(name: &str) -> bool {
    matches!(name, "script" | "style")
}

fn is_self_closing(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
            | "command"
            | "keygen"
            | "menuitem"
    )
}

/// What the output keeps after an element, for its end tag rule.
enum FollowedBy<'a> {
    Nothing,
    Element(&'a str),
    Content,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str;

    #[test]
    fn test_write_collapse_whitespace() {
        for &(input, expected, preceding_whitespace) in &[
            ("", "", false),
            ("  ", " ", false),
            ("   ", " ", false),
            ("   ", "", true),
            (" x      y  ", " x y ", false),
            (" x      y  ", "x y ", true),
            (" x   \n  \t \n   y  ", " x y ", false),
            (" x   \n  \t \n   y  ", "x y ", true),
        ] {
            let mut w = vec![];
            let mut minifier = Minifier::new(&mut w);
            minifier.preceding_whitespace = preceding_whitespace;
            minifier
                .write_collapse_whitespace(
                    input.as_bytes(),
                    reserved_entity,
                    Some(preceding_whitespace),
                )
                .unwrap();

            let s = str::from_utf8(&w).unwrap();

            assert_eq!(expected, s);
        }
    }

    #[test]
    fn test_omit_tags() {
        for &(input, expected, collapse_whitespace, preserve_comments) in &[
            // <html>
            ("<html>", "", true, false),
            // Comments ignored
            ("<html><!-- -->", "", true, false),
            // Comments preserved
            ("<html>     <!-- -->    ", "<html><!-- -->", true, true),
            ("<html><!-- --></html>", "<html><!-- -->", true, true),
            (
                "<html><!-- --></html><!-- -->",
                "<html><!-- --></html><!-- -->",
                true,
                true,
            ),
            (
                "<html>    <!-- -->    </html>    <!-- -->    ",
                "<html><!-- --></html><!-- -->",
                true,
                true,
            ),
            (
                "<html>    <!-- -->    </html>    <!-- -->    ",
                // <body> is implicitly added to the DOM
                "<html><!-- --><body>        </html><!-- -->",
                false,
                true,
            ),
            // <head>
            (
                "<html>   <head>   <title>A</title>     </head>   <body><p>     B  </p> </body>",
                "<title>A</title><p>B",
                true,
                false,
            ),
            (
                "<html>   <head>   <title>A</title>     </head>   <body><p>     B  </p> </body>",
                "<head>   <title>A</title>     </head>   <p>     B   ",
                false,
                false,
            ),
            (
                "<html>   <head><!-- -->   <title>A</title>     </head>   <body><p>     B  </p> </body>",
                "<head><!-- --><title>A</title><p>B",
                true,
                true,
            ),
            // <body>
            ("<body>", "", true, false),
            (
                "<body>    <script>let x = 1;</script>   ",
                "<body><script>let x = 1;</script>",
                true,
                false,
            ),
            (
                "<body>        <style>body{margin:1em}</style>",
                "<body><style>body{margin:1em}</style>",
                true,
                false,
            ),
            ("<body>    <p>A", "<p>A", true, false),
            ("<body id=main>    <p>A", "<body id=main><p>A", true, false),
            // Retain whitespace, whitespace before <p>
            (
                "    <body>    <p>A      ",
                "<body>    <p>A      ",
                false,
                false,
            ),
            // Retain whitespace, touching <p>
            ("<body><p>A</body>", "<p>A", false, false),
            // Comments ignored
            ("<body><p>A</body><!-- -->", "<p>A", false, false),
            // Comments preserved
            (
                "<body><p>A</body><!-- -->",
                "<body><p>A</body><!-- -->",
                false,
                true,
            ),
            // Retain end tag if touching inline element
            (
                "<p>Some text</p><button></button>",
                "<p>Some text</p><button></button>",
                false,
                false,
            ),
            // The end tag is kept when the paragraph ends a parent the
            // parser closes it out of, such as <a>.
            ("<a><p>A</p></a>", "<a><p>A</p></a>", true, false),
            ("<a><p>A</p> </a>", "<a><p>A</p></a>", true, false),
            (
                "<my-widget><p>A</p></my-widget>B",
                "<my-widget><p>A</p></my-widget>B",
                true,
                false,
            ),
            // Elsewhere at the end of a parent it is still omitted.
            ("<div><p>A</p></div>", "<div><p>A</div>", true, false),
            // The <p> end tag stays when text follows it, since omitting it
            // would move that text inside the paragraph.
            ("<p>A</p>B", "<p>A</p>B", true, false),
            (
                "<p>A</p>B<div>C</div>",
                "<p>A</p>B<div>C</div>",
                true,
                false,
            ),
            // Whitespace the minifier drops is not content, so it still omits.
            ("<p>A</p> <div>C</div>", "<p>A<div>C</div>", true, false),
            // A preserved comment is content; a dropped one is not.
            (
                "<p>A</p><!--x--><div>C</div>",
                "<p>A</p><!--x--><div>C</div>",
                true,
                true,
            ),
            (
                "<p>A</p><!--x--><div>C</div>",
                "<p>A<div>C</div>",
                true,
                false,
            ),
            // The same rule for the other optional end tags: a tag that
            // does not close the element keeps its end tag.
            (
                "<ul><li>A</li><div>B</div></ul>",
                "<ul><li>A</li><div>B</div></ul>",
                true,
                false,
            ),
            (
                "<ul><li>A</li><span>B</span></ul>",
                "<ul><li>A</li><span>B</span></ul>",
                true,
                false,
            ),
            (
                "<dl><dt>A</dt><p>B</p></dl>",
                "<dl><dt>A</dt><p>B</dl>",
                true,
                false,
            ),
            // A comment that is kept is content too.
            (
                "<ul><li>A</li><!--x--><li>B</li></ul>",
                "<ul><li>A</li><!--x--><li>B</ul>",
                true,
                true,
            ),
            (
                "<ul><li>A</li><!--x--><li>B</li></ul>",
                "<ul><li>A<li>B</ul>",
                true,
                false,
            ),
            // Where the element is followed by one of its own, the tag is
            // still omitted.
            (
                "<ul><li>A</li><li>B</li></ul>",
                "<ul><li>A<li>B</ul>",
                true,
                false,
            ),
            (
                "<dl><dt>A</dt><dd>B</dd></dl>",
                "<dl><dt>A<dd>B</dl>",
                true,
                false,
            ),
            (
                "<table><thead><tr><th>A</th></tr></thead><tbody><tr><td>B</td></tr></tbody></table>",
                "<table><thead><tr><th>A<tbody><tr><td>B</table>",
                true,
                false,
            ),
        ] {
            let mut w = vec![];
            let mut minifier = Minifier::new(&mut w);
            minifier
                .omit_doctype(true)
                .collapse_whitespace(collapse_whitespace)
                .preserve_comments(preserve_comments);
            minifier.minify(&mut input.as_bytes()).unwrap();

            let s = str::from_utf8(&w).unwrap();

            assert_eq!(expected, s);
        }
    }

    #[test]
    fn test_unquoted_attribute_values_escape_markup() {
        for &(input, expected) in &[
            // A raw `&` would start a character reference on the next parse:
            // the value `x&amp;y` would come back as `x&y`.
            (
                r#"<a href="x&amp;amp;y">x</a>"#,
                "<a href=x&#38;amp;y>x</a>",
            ),
            // A raw `<` or `>` would break the unquoted value and the tag.
            (
                r#"<a title="a&lt;b&gt;c">x</a>"#,
                "<a title=a&lt;b&gt;c>x</a>",
            ),
        ] {
            let mut w = vec![];
            let mut minifier = Minifier::new(&mut w);
            minifier.omit_doctype(true);
            minifier.minify(&mut input.as_bytes()).unwrap();

            let s = str::from_utf8(&w).unwrap();

            assert_eq!(expected, s);
        }
    }
}
