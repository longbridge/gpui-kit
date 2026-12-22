use std::collections::HashMap;
use std::ops::Range;

use gpui::{ElementId, Hsla, SharedString};

use super::{DiffLinePosition, DiffLineRange, DiffSide};

/// A background that marks source lines in place, without changing the
/// selection, copying or layout.
///
/// Decorations paint above the change background and below inline emphasis,
/// search highlights and text; a selected line shows the selection instead.
/// Where several decorations cover a line, the last supplied one is shown.
#[derive(Clone)]
pub struct DiffDecoration {
    range: DiffLineRange,
    background: Option<Hsla>,
}

impl DiffDecoration {
    /// Marks the lines of `range`.
    ///
    /// A range that ends on the other side covers its start side from
    /// `start` onwards and its end side up to `end`.
    pub fn new(range: DiffLineRange) -> Self {
        Self {
            range,
            background: None,
        }
    }
    /// Sets the background, which defaults to a translucent warning color.
    pub fn with_background(mut self, background: impl Into<Hsla>) -> Self {
        self.background = Some(background.into());
        self
    }
    pub fn range(&self) -> &DiffLineRange {
        &self.range
    }
    /// The background set with [`Self::with_background`].
    pub fn background(&self) -> Option<Hsla> {
        self.background
    }

    fn contains(&self, side: DiffSide, line: usize) -> bool {
        let range = &self.range;
        if range.is_single_side() {
            // A same-side range covers its lines in either order.
            let (first, last) = (
                range.start().min(range.end()),
                range.start().max(range.end()),
            );
            side == range.side() && (first..=last).contains(&line)
        } else if side == range.side() {
            line >= range.start()
        } else {
            line <= range.end()
        }
    }
}

/// A painted emphasis on a character span of one source line, such as the
/// matched text of a search hit.
///
/// `span` is a byte range in the line's content, before tab expansion. The
/// fill paints over syntax, inline-change emphasis and decorations, so the
/// span stays visible on marked lines; an active text selection still shows
/// above it.
#[derive(Clone)]
pub struct DiffSpanHighlight {
    position: DiffLinePosition,
    span: Range<usize>,
    background: Option<Hsla>,
    foreground: Option<Hsla>,
    underlined: bool,
}

impl DiffSpanHighlight {
    /// Highlights `span` of the line at `position`.
    pub fn new(position: DiffLinePosition, span: Range<usize>) -> Self {
        Self {
            position,
            span,
            background: None,
            foreground: None,
            underlined: false,
        }
    }
    /// Underlines the span in its text color, the way a link reads.
    pub fn with_underline(mut self) -> Self {
        self.underlined = true;
        self
    }
    /// Sets the fill, which defaults to a translucent warning color. A fully
    /// transparent fill leaves whatever the line shows beneath the span: for
    /// emphasis carried by the text itself, such as a link.
    pub fn with_background(mut self, background: impl Into<Hsla>) -> Self {
        self.background = Some(background.into());
        self
    }
    /// Sets the text color over the fill, keeping it readable on a strong one.
    pub fn with_foreground(mut self, foreground: impl Into<Hsla>) -> Self {
        self.foreground = Some(foreground.into());
        self
    }
    pub fn position(&self) -> &DiffLinePosition {
        &self.position
    }
    pub fn span(&self) -> Range<usize> {
        self.span.clone()
    }
    /// The fill set with [`Self::with_background`].
    pub fn background(&self) -> Option<Hsla> {
        self.background
    }
    /// The text color set with [`Self::with_foreground`].
    pub fn foreground(&self) -> Option<Hsla> {
        self.foreground
    }
    /// True after [`Self::with_underline`].
    pub(crate) fn is_underlined(&self) -> bool {
        self.underlined
    }
}

/// An interactive marker in the lane between the line numbers and the code,
/// such as a comment or diagnostic indicator that opens a details panel.
///
/// The application renders it with [`super::Diff::render_gutter_marker`],
/// usually as a small button, and owns the panel and its focus.
#[derive(Clone)]
pub struct DiffGutterMarker {
    id: ElementId,
    position: DiffLinePosition,
    label: SharedString,
}

impl DiffGutterMarker {
    /// Places a marker beside a source line.
    pub fn new(id: impl Into<ElementId>, position: DiffLinePosition) -> Self {
        Self {
            id: id.into(),
            position,
            label: SharedString::default(),
        }
    }
    /// Sets the accessible label that the rendered marker should announce.
    pub fn with_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }
    pub fn id(&self) -> &ElementId {
        &self.id
    }
    pub fn position(&self) -> &DiffLinePosition {
        &self.position
    }
    pub fn label(&self) -> &SharedString {
        &self.label
    }
}

/// Decorations by file path, in supplied order.
#[derive(Default)]
pub(super) struct Decorations {
    files: HashMap<SharedString, Vec<DiffDecoration>>,
}

impl Decorations {
    pub(super) fn new(decorations: impl IntoIterator<Item = DiffDecoration>) -> Self {
        let mut index = Self::default();
        for decoration in decorations {
            index
                .files
                .entry(decoration.range.path().clone())
                .or_default()
                .push(decoration);
        }
        index
    }

    /// The decoration shown on a line: the last supplied one covering it.
    pub(super) fn at(&self, position: &DiffLinePosition) -> Option<&DiffDecoration> {
        self.files
            .get(position.path())?
            .iter()
            .rev()
            .find(|decoration| decoration.contains(position.side(), position.line()))
    }
}

/// Span highlights by line, in supplied order.
#[derive(Default)]
pub(super) struct SpanHighlights {
    lines: HashMap<DiffLinePosition, Vec<DiffSpanHighlight>>,
}

impl SpanHighlights {
    pub(super) fn new(highlights: impl IntoIterator<Item = DiffSpanHighlight>) -> Self {
        let mut index = Self::default();
        for highlight in highlights {
            index
                .lines
                .entry(highlight.position.clone())
                .or_default()
                .push(highlight);
        }
        index
    }

    pub(super) fn at(&self, position: &DiffLinePosition) -> Option<&[DiffSpanHighlight]> {
        self.lines.get(position).map(Vec::as_slice)
    }
}

/// Gutter markers by line, keeping the first supplied for each line.
#[derive(Default)]
pub(super) struct GutterMarkers {
    lines: HashMap<DiffLinePosition, DiffGutterMarker>,
}

impl GutterMarkers {
    pub(super) fn new(markers: impl IntoIterator<Item = DiffGutterMarker>) -> Self {
        let mut index = Self::default();
        for marker in markers {
            index.lines.entry(marker.position.clone()).or_insert(marker);
        }
        index
    }

    pub(super) fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub(super) fn at(&self, position: &DiffLinePosition) -> Option<&DiffGutterMarker> {
        self.lines.get(position)
    }
}
