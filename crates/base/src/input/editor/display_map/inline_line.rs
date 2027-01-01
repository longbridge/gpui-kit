//! A visual row whose offsets remain in source UTF-8 bytes.
use gpui::{App, Pixels, Point, ShapedLine, SharedString, TextAlign, Window, point, px};
use std::{cell::OnceCell, ops::Range, rc::Rc};
use unicode_bidi::Level;

use super::bidi_caret::{BidiCaretMap, has_rtl, x_for_index_in_order};
use super::cell_index::CellIndex;

pub(crate) struct InlineFragment {
    pub(crate) range: Range<usize>,
    pub(crate) x: Pixels,
    pub(crate) width: Pixels,
    pub(crate) text: Option<ShapedLine>,
    /// An unshaped span of a windowed long line, measured cell by cell.
    pub(crate) cells: Option<Rc<CellIndex>>,
    /// For an inlay, whose `range` is empty: whether the caret at its offset is drawn
    /// before it rather than after.
    pub(crate) caret_before: bool,
}

impl InlineFragment {
    fn x_for_index(&self, ix: usize) -> Pixels {
        if let Some(cells) = &self.cells {
            // Measured span: relative to the fragment so it joins its neighbours.
            return self.x + cells.x_for_byte(ix.max(self.range.start))
                - cells.x_for_byte(self.range.start);
        }
        self.x
            + self.text.as_ref().map_or(
                if ix <= self.range.start {
                    px(0.)
                } else {
                    self.width
                },
                |line| line.x_for_index(ix.saturating_sub(self.range.start)),
            )
    }
}

pub(crate) struct InputLine {
    pub(crate) len: usize,
    pub(crate) width: Pixels,
    pub(crate) text: SharedString,
    content: Content,
    /// The direction the row was given with a mark, or `None` for that of its own text.
    direction: Option<Level>,
    /// Visual caret map for a shaped row with bidi text. `None` when logical
    /// order and x agree, where GPUI's own lookups are exact. Built by the first
    /// lookup, see [`Self::bidi`]: a draw only paints most rows.
    bidi: OnceCell<Option<BidiCaretMap>>,
}
// A shaped row is boxed: `ShapedLine` keeps its decoration runs inline, kilobytes
// per row, and a long wrapped line lays out tens of thousands of unshaped rows
// that would otherwise each be that large. Only shaped rows near the viewport
// pay the allocation.
enum Content {
    Text(Box<ShapedLine>),
    Inline(Vec<InlineFragment>),
}
impl From<ShapedLine> for InputLine {
    fn from(line: ShapedLine) -> Self {
        Self::from(Box::new(line))
    }
}
impl From<Box<ShapedLine>> for InputLine {
    fn from(line: Box<ShapedLine>) -> Self {
        let text = line.text.clone();
        Self::shaped(line.len, line, text, None)
    }
}
impl InputLine {
    /// The row `text` of a paragraph in `direction`, from `line`, which is `text` shaped after
    /// an invisible direction mark.
    ///
    /// The mark stays in `line` and is painted with it, as a mark typed into the text is. Only
    /// the caret map leaves it out, so a row without glyphs, which has no map, is refused.
    pub(crate) fn after_mark(
        line: Box<ShapedLine>,
        text: SharedString,
        direction: Level,
    ) -> Option<Self> {
        let mark = line.len - text.len();
        let mut glyphs = line.runs.iter().flat_map(|run| run.glyphs.iter());
        glyphs
            .any(|glyph| glyph.index >= mark)
            .then(|| Self::shaped(text.len(), line, text, Some(direction)))
    }
    fn shaped(
        len: usize,
        line: Box<ShapedLine>,
        text: SharedString,
        direction: Option<Level>,
    ) -> Self {
        Self {
            len,
            width: line.width,
            text,
            content: Content::Text(line),
            direction,
            bidi: OnceCell::new(),
        }
    }
    fn bidi(&self) -> Option<&BidiCaretMap> {
        let Content::Text(line) = &self.content else {
            return None;
        };
        self.bidi
            .get_or_init(|| BidiCaretMap::new(line, &self.text, self.direction))
            .as_ref()
    }
    pub(crate) fn inline(text: SharedString, fragments: Vec<InlineFragment>) -> Self {
        let width = fragments.last().map_or(px(0.), |f| f.x + f.width);
        Self {
            len: text.len(),
            text,
            width,
            content: Content::Inline(fragments),
            direction: None,
            bidi: OnceCell::new(),
        }
    }
    /// A long monospace line of which only `shaped` (covering `window`) was
    /// shaped. The bytes before and after the window keep exact cell geometry from `cells`, so
    /// carets, selections, and hit testing work anywhere on the line without shaping all of it.
    pub(crate) fn windowed(cells: Rc<CellIndex>, window: Range<usize>, shaped: ShapedLine) -> Self {
        let len = cells.text().len();
        let start_x = cells.x_for_byte(window.start);
        let mut fragments = Vec::with_capacity(3);
        if window.start > 0 {
            fragments.push(InlineFragment {
                range: 0..window.start,
                x: px(0.),
                width: start_x,
                text: None,
                cells: Some(cells.clone()),
                caret_before: false,
            });
        }
        let shaped_width = shaped.width;
        let end = window.end;
        fragments.push(InlineFragment {
            range: window,
            x: start_x,
            width: shaped_width,
            text: Some(shaped),
            cells: None,
            caret_before: false,
        });
        if end < len {
            // Anchored on the cell grid (which the shaped window matches for a verified
            // monospace line), so every unshaped byte keeps its exact column position.
            let end_x = cells.x_for_byte(end);
            fragments.push(InlineFragment {
                range: end..len,
                x: end_x,
                width: (cells.width() - end_x).max(px(0.)),
                text: None,
                cells: Some(cells.clone()),
                caret_before: false,
            });
        }
        let width = fragments.last().map_or(px(0.), |f| f.x + f.width);
        Self {
            len,
            text: cells.text().clone(),
            width,
            content: Content::Inline(fragments),
            direction: None,
            bidi: OnceCell::new(),
        }
    }

    /// Whether this row is a windowed long line with unshaped, cell-measured spans.
    pub(crate) fn is_windowed(&self) -> bool {
        matches!(&self.content, Content::Inline(fragments) if fragments.iter().any(|f| f.cells.is_some()))
    }

    /// Byte ranges of this row that are painted with shaped glyphs.
    pub(crate) fn shaped_ranges(&self) -> Vec<Range<usize>> {
        match &self.content {
            Content::Text(_) => vec![0..self.len],
            Content::Inline(fragments) => fragments
                .iter()
                .filter(|f| f.text.is_some())
                .map(|f| f.range.clone())
                .collect(),
        }
    }

    /// The parts of [`Self::shaped_ranges`] that reach the x range `visible`.
    ///
    /// A row that can have bidi text is not cut: its order on screen is not that of its bytes.
    pub(crate) fn shaped_ranges_within(&self, visible: Range<Pixels>) -> Vec<Range<usize>> {
        let mut ranges = self.shaped_ranges();
        let is_in_order = match &self.content {
            Content::Text(_) => self.bidi().is_none(),
            // Rows with inlays keep no bidi map, and right-to-left text is never windowed.
            Content::Inline(_) => self.is_windowed() || !has_rtl(&self.text),
        };
        if is_in_order && !ranges.is_empty() {
            let start = self.closest_index_for_x(visible.start);
            let end = self.closest_index_for_x(visible.end);
            for range in &mut ranges {
                *range = range.start.max(start)..range.end.min(end);
            }
            ranges.retain(|range| range.start < range.end);
        }
        ranges
    }

    /// A row away from the viewport, keeping its length without being shaped.
    ///
    /// It has no glyphs and no width: it is never painted where it can be seen, and only its
    /// length is needed to place the rows after it.
    pub(crate) fn unshaped(len: usize) -> Self {
        Self {
            len,
            width: px(0.),
            text: SharedString::default(),
            content: Content::Inline(Vec::new()),
            direction: None,
            bidi: OnceCell::new(),
        }
    }
    /// The source offset and left edge of each glyph of a row shaped in one piece, without the
    /// direction mark it may have been shaped after.
    #[cfg(all(test, any(not(windows), feature = "gpui-fast")))]
    pub(crate) fn glyphs(&self) -> Vec<(usize, Pixels)> {
        let Content::Text(line) = &self.content else {
            return Vec::new();
        };
        let mark = line.len - self.len;
        let glyphs = line.runs.iter().flat_map(|run| run.glyphs.iter());
        glyphs
            .filter(|glyph| glyph.index >= mark)
            .map(|glyph| (glyph.index - mark, glyph.position.x))
            .collect()
    }
    pub(crate) fn x_for_index(&self, ix: usize) -> Pixels {
        if let Some(bidi) = self.bidi() {
            return bidi.x_for_index(ix);
        }
        match &self.content {
            Content::Text(line) => x_for_index_in_order(line, ix),
            Content::Inline(fragments) => {
                for f in fragments {
                    if ix < f.range.end || (ix == f.range.start && f.caret_before) {
                        return f.x_for_index(ix);
                    }
                }
                self.width
            }
        }
    }
    pub(crate) fn closest_index_for_x(&self, x: Pixels) -> usize {
        if let Some(bidi) = self.bidi() {
            return bidi.closest_index_for_x(x);
        }
        match &self.content {
            Content::Text(line) => line.closest_index_for_x(x),
            Content::Inline(fragments) => {
                for f in fragments {
                    if let Some(cells) = &f.cells
                        && x <= f.x + f.width
                    {
                        let local = x - f.x + cells.x_for_byte(f.range.start);
                        return cells
                            .closest_byte_for_x(local)
                            .clamp(f.range.start, f.range.end);
                    }
                    if x <= f.x + f.width {
                        // A click on an inlay lands on its offset.
                        return f.text.as_ref().filter(|_| !f.range.is_empty()).map_or(
                            if x - f.x < f.width / 2. {
                                f.range.start
                            } else {
                                f.range.end
                            },
                            |line| f.range.start + line.closest_index_for_x(x - f.x),
                        );
                    }
                }
                self.len
            }
        }
    }
    /// The left and right edges of the characters in `range`.
    /// Unlike [`Self::x_for_index`], an inlay at either end is outside them.
    pub(crate) fn x_range_for_chars(&self, range: Range<usize>) -> (Pixels, Pixels) {
        match &self.content {
            Content::Text(_) => {
                let start = self.x_for_index(range.start);
                let end = self.x_for_index(range.end);
                (start.min(end), start.max(end))
            }
            Content::Inline(fragments) => {
                let mut text = fragments.iter().filter(|f| !f.range.is_empty());
                let start = text.clone().find(|f| range.start < f.range.end);
                let end = text.find(|f| range.end <= f.range.end);
                let x = |fragment: Option<&InlineFragment>, ix| {
                    fragment.map_or(self.width, |f| f.x_for_index(ix))
                };
                (x(start, range.start), x(end, range.end))
            }
        }
    }
    pub(crate) fn index_for_x(&self, x: Pixels) -> Option<usize> {
        if let Some(bidi) = self.bidi() {
            return (x < bidi.width()).then(|| bidi.closest_index_for_x(x));
        }
        match &self.content {
            Content::Text(line) => line.index_for_x(x),
            Content::Inline(_) => {
                (x >= px(0.) && x <= self.width).then(|| self.closest_index_for_x(x))
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_pass(pos, height, align, width, false, window, cx);
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_background(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_pass(pos, height, align, width, true, window, cx);
    }
    #[allow(clippy::too_many_arguments)]
    fn paint_pass(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        background: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let paint = |line: &ShapedLine, pos, align, width, window: &mut Window, cx: &mut App| {
            if background {
                let _ = line.paint_background(pos, height, align, width, window, cx);
            } else {
                let _ = line.paint(pos, height, align, width, window, cx);
            }
        };
        match &self.content {
            Content::Text(line) => paint(line, pos, align, width, window, cx),
            Content::Inline(fragments) => {
                let remaining = (width.unwrap_or(self.width) - self.width).max(px(0.));
                let offset = match align {
                    TextAlign::Right => remaining,
                    TextAlign::Center => remaining / 2.,
                    _ => px(0.),
                };
                for f in fragments {
                    if let Some(line) = &f.text {
                        paint(
                            line,
                            pos + point(offset + f.x, px(0.)),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
        }
    }
}
