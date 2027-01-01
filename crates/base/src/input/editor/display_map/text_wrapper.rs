use super::inline_line::InputLine;
mod char_widths;
mod measurements;
mod monospace;
mod wrap_width;
use char_widths::{CharWidths, LineWidths};
use gpui::Half;
use measurements::WidthMeasurements;
use monospace::{MonospaceWidths, is_printable_ascii};
use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;
use web_time::Instant;
use wrap_width::{MeasuredWrap, WidthRange};

use gpui::{
    App, Bounds, ContentMask, Font, FontStyle, FontWeight, LineFragment, Pixels, Point, ShapedLine,
    Size, TextAlign, Window, point, px, size,
};
use ropey::Rope;
use smallvec::SmallVec;
use sum_tree::{Bias, Dimensions, SumTree};
use unicode_bidi::{Direction, Level, get_base_direction};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::input::{
    Point as TreeSitterPoint, RopeExt, TabSize,
    layout::{LastLayout, WhitespaceIndicators},
    tab_stops::{expanded_width, tab_stop_width},
};

/// A byte range drawn in another weight or style than the wrapper's font, such as a bold
/// text decoration. Wrapping measures it as drawn, so it does not run past the wrap width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FontSpan {
    pub(crate) range: Range<usize>,
    pub(crate) weight: Option<FontWeight>,
    pub(crate) style: Option<FontStyle>,
}

impl FontSpan {
    fn font(&self, base: &Font) -> Font {
        Font {
            weight: self.weight.unwrap_or(base.weight),
            style: self.style.unwrap_or(base.style),
            ..base.clone()
        }
    }
}

/// Controls how soft-wrapped continuation lines are indented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WrappingIndent {
    /// Continuation lines start flush-left at the full editor width.
    None,
    /// Continuation lines keep the same indentation as the first line.
    #[default]
    Same,
}

/// Unmodified upstream character-first algorithm is the independent differential-test oracle.
#[cfg(test)]
fn measured_wrap_boundaries(
    text: &str,
    width: Pixels,
    wrapping_indent: WrappingIndent,
    mut measure: impl FnMut(&str) -> Pixels,
) -> Vec<gpui::Boundary> {
    let indent = if wrapping_indent == WrappingIndent::Same {
        text.chars()
            .take_while(|&c| c == ' ')
            .count()
            .min(gpui::LineWrapper::MAX_INDENT as usize)
    } else {
        0
    };
    let indent_width = measure(&text[..indent]);
    let ends: Vec<usize> = text
        .grapheme_indices(true)
        .map(|(ix, grapheme)| ix + grapheme.len())
        .collect();
    let opportunities: Vec<usize> = unicode_linebreak::linebreaks(text)
        .map(|(ix, _)| ix)
        .filter(|ix| ends.binary_search(ix).is_ok())
        .collect();
    let mut result = Vec::new();
    let mut first = 0;
    let mut start = 0;
    while first < ends.len() {
        let available = if start == 0 {
            width
        } else {
            width - indent_width
        };
        // Find the fitting prefix locally. Exponential probing avoids shaping
        // the entire remaining logical line for every visual row of a long paste.
        let remaining = ends.len() - first;
        let mut low = 0;
        let mut high = 1;
        while measure(&text[start..ends[first + high - 1]]) <= available {
            low = high;
            if high == remaining {
                break;
            }
            high = (high * 2).min(remaining);
        }
        while low + 1 < high {
            let mid = (low + high) / 2;
            if measure(&text[start..ends[first + mid - 1]]) <= available {
                low = mid;
            } else {
                high = mid;
            }
        }
        // An indivisible grapheme wider than the viewport still consumes a row.
        let fitting_end = ends[first + low.max(1) - 1];
        if fitting_end == text.len() {
            break;
        }
        let candidate = opportunities.partition_point(|&ix| ix <= fitting_end);
        let end = candidate
            .checked_sub(1)
            .map(|ix| opportunities[ix])
            .filter(|&ix| ix > start && (start != 0 || ix > indent))
            .unwrap_or(fitting_end);
        result.push(gpui::Boundary {
            ix: end,
            next_indent: indent as u32,
        });
        first = ends.partition_point(|&ix| ix <= end);
        start = end;
    }
    result
}

/// [`measured_wrap`] for printable ASCII in a font whose widths come from `widths`.
///
/// A byte is a character here, and the lookup equals the shaped width up to rounding. Widths also
/// grow with every character, so a line that fits whole needs no search: every prefix the search
/// would probe fits too, and the widest of them is the whole line.
fn monospace_wrap(
    text: &str,
    width: Pixels,
    wrapping_indent: WrappingIndent,
    scratch: &mut WrapScratch,
    widths: &MonospaceWidths,
    mut shaped: impl FnMut(&str) -> Pixels,
) -> MeasuredWrap {
    if text.is_empty() {
        return MeasuredWrap::unbroken(WidthRange::all());
    }
    if let Some(line_width) = widths.width(text.len())
        && line_width <= width
    {
        let mut valid_widths = WidthRange::all();
        valid_widths.fits(line_width, width, px(0.));
        return MeasuredWrap::unbroken(valid_widths);
    }
    measured_wrap(text, width, wrapping_indent, scratch, |text| {
        widths.width(text.len()).unwrap_or_else(|| shaped(text))
    })
}

/// [`measured_wrap`] for a line whose widths come from `widths`.
///
/// Widths grow with every character, so a line that fits whole needs no search. `shaped` measures
/// the few ranges whose tabs the sums cannot place for certain.
fn fast_wrap(
    text: &str,
    width: Pixels,
    wrapping_indent: WrappingIndent,
    scratch: &mut WrapScratch,
    widths: &LineWidths<'_>,
    mut shaped: impl FnMut(&str) -> Pixels,
) -> MeasuredWrap {
    let mut measure = |range: Range<usize>| {
        widths
            .width_in_row(range.clone(), width)
            .unwrap_or_else(|| shaped(&text[range]))
    };
    if widths.width_without_tabs() <= width {
        let line_width = measure(0..text.len());
        if line_width <= width {
            let mut valid_widths = WidthRange::all();
            valid_widths.fits(line_width, width, px(0.));
            return MeasuredWrap::unbroken(valid_widths);
        }
    }
    // Every character these widths cover is a grapheme of its own, see `is_fast_char`.
    let ends = GraphemeEnds::of_chars(text, &mut scratch.ends);
    measured_wrap_ends(
        text,
        width,
        wrapping_indent,
        ends,
        &mut scratch.opportunities,
        measure,
    )
}

/// Preserve the measured comparisons that make these breaks valid at nearby widths.
fn measured_wrap(
    text: &str,
    width: Pixels,
    wrapping_indent: WrappingIndent,
    scratch: &mut WrapScratch,
    mut measure: impl FnMut(&str) -> Pixels,
) -> MeasuredWrap {
    measured_wrap_ranges(text, width, wrapping_indent, scratch, |range| {
        measure(&text[range])
    })
}

/// The break search behind [`measured_wrap`], measuring byte ranges of `text`.
fn measured_wrap_ranges(
    text: &str,
    width: Pixels,
    wrapping_indent: WrappingIndent,
    scratch: &mut WrapScratch,
    measure: impl FnMut(Range<usize>) -> Pixels,
) -> MeasuredWrap {
    let ends = GraphemeEnds::new(text, &mut scratch.ends);
    measured_wrap_ends(
        text,
        width,
        wrapping_indent,
        ends,
        &mut scratch.opportunities,
        measure,
    )
}

/// [`measured_wrap_ranges`] for a text whose graphemes end at `ends`.
fn measured_wrap_ends(
    text: &str,
    width: Pixels,
    wrapping_indent: WrappingIndent,
    ends: GraphemeEnds<'_>,
    opportunities: &mut Vec<usize>,
    mut measure: impl FnMut(Range<usize>) -> Pixels,
) -> MeasuredWrap {
    #[cfg(test)]
    wrap_width::MEASURED_LINES.with(|count| count.set(count.get() + 1));
    let mut valid_widths = WidthRange::all();
    let indent = if wrapping_indent == WrappingIndent::Same {
        text.chars()
            .take_while(|&c| c == ' ')
            .count()
            .min(gpui::LineWrapper::MAX_INDENT as usize)
    } else {
        0
    };
    let indent_width = measure(0..indent);
    opportunities.clear();
    opportunities.extend(
        unicode_linebreak::linebreaks(text)
            .map(|(ix, _)| ix)
            .filter(|&ix| ends.contains(ix)),
    );
    let opportunities = opportunities.as_slice();
    let mut result = Vec::new();
    let mut first = 0;
    let mut start = 0;
    while first < ends.len() {
        let available = if start == 0 {
            width
        } else {
            width - indent_width
        };
        // Probe legal word breaks first. Character-fit changes inside the same word do not
        // change the result, so they must not invalidate a cached line during a divider drag.
        // Bound word probes before shaping: a single word can span the entire remaining line.
        // Beyond this local window, use the original exponential grapheme search instead.
        const MAX_WORD_PROBE_GRAPHEMES: usize = 256;
        let word_probe_end = if first + MAX_WORD_PROBE_GRAPHEMES <= ends.len() {
            ends.get(first + MAX_WORD_PROBE_GRAPHEMES - 1)
        } else {
            text.len()
        };
        let mut fits = |end: usize, limit: Option<usize>| {
            if limit.is_some_and(|limit| end > limit) {
                return None;
            }
            Some(valid_widths.fits(
                measure(start..end),
                available,
                if start == 0 { px(0.) } else { indent_width },
            ))
        };
        let first_word =
            opportunities.partition_point(|&ix| ix <= start || (start == 0 && ix <= indent));
        let words = &opportunities[first_word..];
        let end = if let Some(word_count) =
            fitting_count(words.len(), |ix| fits(words[ix], Some(word_probe_end)))
            && word_count > 0
        {
            words[word_count - 1]
        } else {
            // An oversized word retains the original complete-grapheme fallback. At least one
            // grapheme is consumed even when it is wider than the available viewport.
            let count =
                fitting_count(ends.len() - first, |ix| fits(ends.get(first + ix), None)).unwrap();
            let fitting_end = ends.get(first + count.max(1) - 1);
            if fitting_end == text.len() {
                break;
            }
            let word_count = words.partition_point(|&ix| ix <= fitting_end);
            word_count
                .checked_sub(1)
                .map(|ix| words[ix])
                .unwrap_or(fitting_end)
        };
        if end == text.len() {
            break;
        }
        result.push(gpui::Boundary {
            ix: end,
            next_indent: indent as u32,
        });
        first = ends.count_through(end);
        start = end;
    }
    MeasuredWrap {
        boundaries: result,
        valid_widths,
    }
}

/// How many leading candidates fit, by exponential then binary search over `fits(index)`.
///
/// `None` when a probe returns `None`, which a caller uses to bound how far it measures.
fn fitting_count(count: usize, mut fits: impl FnMut(usize) -> Option<bool>) -> Option<usize> {
    let mut low = 0;
    let mut high = 1;
    while high <= count && fits(high - 1)? {
        low = high;
        if high == count {
            break;
        }
        high = (high * 2).min(count);
    }
    while low + 1 < high {
        let mid = (low + high) / 2;
        if fits(mid - 1)? {
            low = mid;
        } else {
            high = mid;
        }
    }
    Some(low)
}

/// Buffers [`measured_wrap`] refills for every line, kept so a document does not allocate them
/// once per line.
#[derive(Default)]
struct WrapScratch {
    ends: Vec<usize>,
    opportunities: Vec<usize>,
}

impl WrapScratch {
    /// A buffer grown for one giant line is not kept around afterwards.
    fn release_excess(&mut self) {
        const MAX_RETAINED: usize = 64 * 1024;
        if self.ends.capacity() > MAX_RETAINED || self.opportunities.capacity() > MAX_RETAINED {
            *self = Self::default();
        }
    }
}

/// End offsets of a line's grapheme clusters.
#[derive(Clone, Copy)]
enum GraphemeEnds<'a> {
    /// ASCII of this byte length, where every byte is its own grapheme.
    Bytes(usize),
    Segmented(&'a [usize]),
}

impl<'a> GraphemeEnds<'a> {
    fn new(text: &str, buffer: &'a mut Vec<usize>) -> Self {
        if is_printable_ascii(text) {
            return Self::Bytes(text.len());
        }
        buffer.clear();
        buffer.extend(
            text.grapheme_indices(true)
                .map(|(ix, grapheme)| ix + grapheme.len()),
        );
        Self::Segmented(buffer.as_slice())
    }

    /// Ends for a text in which every character is a grapheme of its own.
    fn of_chars(text: &str, buffer: &'a mut Vec<usize>) -> Self {
        if text.is_ascii() {
            return Self::Bytes(text.len());
        }
        buffer.clear();
        buffer.extend(text.char_indices().map(|(ix, c)| ix + c.len_utf8()));
        Self::Segmented(buffer.as_slice())
    }

    fn len(self) -> usize {
        match self {
            Self::Bytes(len) => len,
            Self::Segmented(ends) => ends.len(),
        }
    }

    fn get(self, index: usize) -> usize {
        match self {
            Self::Bytes(_) => index + 1,
            Self::Segmented(ends) => ends[index],
        }
    }

    /// Number of graphemes ending at or before `offset`.
    fn count_through(self, offset: usize) -> usize {
        match self {
            Self::Bytes(len) => offset.min(len),
            Self::Segmented(ends) => ends.partition_point(|&ix| ix <= offset),
        }
    }

    fn contains(self, offset: usize) -> bool {
        match self {
            Self::Bytes(len) => (1..=len).contains(&offset),
            Self::Segmented(ends) => ends.binary_search(&offset).is_ok(),
        }
    }
}

/// What a rewrap keeps from the previous wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reuse {
    /// The text, font, tab stops or inline metrics changed, so every line is remeasured.
    Nothing,
    /// The font and tab stops are unchanged, so measurements are kept.
    Measurements,
}

/// Rows of `bytes_per_row` bytes for the `len` bytes of the line at `line_start`, cut at
/// character boundaries: an estimate for a line not wrapped yet.
fn estimated_rows(
    text: &Rope,
    line_start: usize,
    len: usize,
    bytes_per_row: usize,
) -> SmallVec<[Range<usize>; 1]> {
    let mut rows = SmallVec::new();
    let mut start = 0;
    while len - start > bytes_per_row {
        let mut end = text.clip_offset(line_start + start + bytes_per_row, Bias::Left) - line_start;
        if end <= start {
            // A character longer than a row.
            end = text.clip_offset(line_start + start + 1, Bias::Right) - line_start;
        }
        rows.push(start..end);
        start = end;
    }
    rows.push(start..len);
    rows
}

/// Whether `text` can have a character that starts a right-to-left paragraph.
///
/// It compares bytes and not characters, so a long line without a letter costs next to nothing
/// here, while [`get_base_direction`] looks up every character of it.
fn can_have_rtl(text: &str) -> bool {
    let is_candidate = |lead: u8, next: u8| {
        // U+0580..=U+07FF, U+0800..=U+08FF, U+FB00..=U+FEFF, U+10000..=U+10FFF,
        // U+1E000..=U+1EFFF, and U+200F, which ends in these two bytes.
        (0xD6..=0xDF).contains(&lead)
            | ((lead == 0xE0) & (0xA0..=0xA3).contains(&next))
            | ((lead == 0xEF) & (0xAC..=0xBB).contains(&next))
            | ((lead == 0xF0) & ((next == 0x90) | (next == 0x9E)))
            | ((lead == 0x80) & (next == 0x8F))
    };
    // The bytes that can start such a character, or end U+200F. Some CJK and emoji have them too.
    let may_be_candidate =
        |byte: u8| (0xD6..=0xE0).contains(&byte) | (0xEF..=0xF0).contains(&byte) | (byte == 0x8F);
    const CHUNK: usize = 64;
    let bytes = text.as_bytes();
    // Whole chunks without an early exit, for the compiler to use vector instructions.
    bytes.chunks(CHUNK).enumerate().any(|(ix, chunk)| {
        if !chunk
            .iter()
            .fold(false, |found, &byte| found | may_be_candidate(byte))
        {
            return false;
        }
        // With the byte on either side, for a pair that crosses the edge of the chunk.
        let start = (ix * CHUNK).saturating_sub(1);
        let end = ((ix + 1) * CHUNK + 1).min(bytes.len());
        let lead = &bytes[start..end];
        let pairs = lead.iter().zip(&lead[1..]);
        pairs.fold(false, |found, (&lead, &next)| {
            found | is_candidate(lead, next)
        })
    })
}

/// Whether the text system finds a right-to-left direction in `text`, which is that of its
/// first strong character (UAX #9, P2 and P3).
fn starts_right_to_left(text: &str) -> bool {
    // In ASCII only the letters are strong, and only control characters can end a paragraph. So
    // most rows are answered here, or need one character looked up.
    let first = text
        .bytes()
        .position(|byte| byte.is_ascii_alphabetic() || byte.is_ascii_control() || !byte.is_ascii());
    first.is_some_and(|at| {
        !text.as_bytes()[at].is_ascii_alphabetic()
            && get_base_direction(&text[at..]) == Direction::Rtl
    })
}

/// Whether `row` has to be turned to get the direction of its `paragraph`.
fn is_turned(row: &str, paragraph: Level) -> bool {
    // Tabs are only widened from left to right, so a row with one is not turned to the other side.
    !row.is_empty()
        && starts_right_to_left(row) != paragraph.is_rtl()
        && (paragraph.is_ltr() || !row.contains('\t'))
}

/// What the text of a line says about the direction of its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineDirection {
    /// Not read yet: the line has always been in one row, which is a whole paragraph already.
    Unknown,
    /// No row has to be turned, wherever the line breaks.
    Plain,
    /// The direction of the paragraph, and whether a row has to be turned to get it.
    Paragraph { level: Level, turned: bool },
}

impl LineDirection {
    /// The direction of `line` in these `rows`, where `known` is what an earlier wrap of the same
    /// text found, so that a change of width does not read the text again.
    fn new(line: &str, rows: &[Range<usize>], known: Self) -> Self {
        let level = match known {
            Self::Plain => return known,
            Self::Paragraph { level, .. } => level,
            Self::Unknown if rows.len() < 2 => return known,
            Self::Unknown => {
                // On Windows official GPUI lays every line out from left to right.
                let one_direction = cfg!(all(windows, not(feature = "gpui-fast")));
                if one_direction || line.is_ascii() || !can_have_rtl(line) {
                    return Self::Plain;
                }
                match get_base_direction(line) {
                    Direction::Rtl => Level::rtl(),
                    Direction::Ltr => Level::ltr(),
                    // Without a strong character there is no direction to keep.
                    Direction::Mixed => return Self::Plain,
                }
            }
        };
        let turned = rows.len() > 1 && rows.iter().any(|row| is_turned(&line[row.clone()], level));
        Self::Paragraph { level, turned }
    }
}

/// A line with soft wrapped lines info.
#[derive(Debug, Clone)]
pub(crate) struct LineItem {
    /// The byte length of the line, without the end `\n`.
    len: usize,
    /// Number of leading characters of the line reserved as indentation for continuation wrapped
    /// lines, when [`WrappingIndent::Same`] is used.
    ///
    /// Zero when [`WrappingIndent::None`] is used or the line is not wrapped.
    /// At most [`gpui::LineWrapper::MAX_INDENT`].
    pub(crate) indent: u16,
    /// Found when the line is wrapped, so that a draw does not read a whole line for it.
    direction: LineDirection,
    /// The soft wrapped lines relative byte range (0..len) of this line (Include first line).
    ///
    /// Not contains the line end `\n`.
    pub(crate) wrapped_lines: SmallVec<[Range<usize>; 1]>,
    /// Width-only reuse is valid only while every measured fit decision stays unchanged.
    valid_widths: WidthRange,
    /// The wrapper's generation when the line was wrapped. A lower one than the wrapper's
    /// means the line still waits to be wrapped at the current width and font, and keeps its
    /// old rows, or rows estimated from its length, until then.
    generation: u32,
}

impl LineItem {
    /// Get the bytes length of this line.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Get number of soft wrapped lines of this line (include the first line).
    #[inline]
    pub(crate) fn lines_len(&self) -> usize {
        self.wrapped_lines.len()
    }

    /// The direction to shape `row` of this line in, when it is not the one it gets on its own.
    pub(crate) fn row_direction(&self, row: &str) -> Option<Level> {
        match self.direction {
            LineDirection::Paragraph {
                level,
                turned: true,
            } if is_turned(row, level) => Some(level),
            _ => None,
        }
    }

    /// A line of `len` bytes shown as one row, as [`TextWrapper::wrap_line_item`] makes it when
    /// the text is not wrapped.
    fn unwrapped(len: usize, generation: u32) -> Self {
        let mut wrapped_lines = SmallVec::new();
        wrapped_lines.push(0..len);
        Self {
            len,
            indent: 0,
            wrapped_lines,
            direction: LineDirection::Unknown,
            valid_widths: WidthRange::all(),
            generation,
        }
    }
}

/// Most rows in a [`PlainBlock`] made by a scan. An edit rescans the blocks it touches, so this
/// bounds the work of an edit, while the block list stays a few bytes per thousand rows.
const PLAIN_BLOCK_ROWS: usize = 1024;

/// Consecutive rows of unwrapped text with their longest line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlainBlock {
    rows: usize,
    longest_len: usize,
    /// First row in the block with `longest_len` bytes, counted from the block start.
    longest_at: usize,
}

/// What the row queries need while the text is not wrapped: each buffer line is one row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlainLines {
    rows: usize,
    /// First row with the greatest byte length, as [`LineSummary::longest_row`].
    longest_row: usize,
    longest_len: usize,
    /// All rows in order, grouped so an edit rescans only the blocks it touches.
    blocks: Vec<PlainBlock>,
}

impl PlainLines {
    /// Walk every line of `text`.
    fn scan(text: &Rope) -> Self {
        let blocks = Self::scan_blocks(text, 0, None).unwrap_or_default();
        Self::from_blocks(blocks)
    }

    /// Blocks for the `rows` lines from `start_row` on, or for all of them when `rows` is `None`.
    /// `None` when the text has fewer lines than asked for.
    fn scan_blocks(text: &Rope, start_row: usize, rows: Option<usize>) -> Option<Vec<PlainBlock>> {
        let mut blocks = Vec::new();
        let mut block = PlainBlock {
            rows: 0,
            longest_len: 0,
            longest_at: 0,
        };
        let mut lens = LineLens::new(text, start_row);
        for _ in 0..rows.unwrap_or(usize::MAX) {
            let Some(len) = lens.next() else {
                if rows.is_some() {
                    return None;
                }
                break;
            };
            if block.rows == PLAIN_BLOCK_ROWS {
                blocks.push(block);
                block = PlainBlock {
                    rows: 0,
                    longest_len: 0,
                    longest_at: 0,
                };
            }
            if block.rows == 0 || len > block.longest_len {
                block.longest_len = len;
                block.longest_at = block.rows;
            }
            block.rows += 1;
        }
        if block.rows > 0 {
            blocks.push(block);
        }
        Some(blocks)
    }

    fn from_blocks(blocks: Vec<PlainBlock>) -> Self {
        let mut plain = Self {
            rows: 0,
            longest_row: 0,
            longest_len: 0,
            blocks: Vec::new(),
        };
        for block in &blocks {
            // Strictly longer, so a tie keeps the first row.
            if plain.rows == 0 || block.longest_len > plain.longest_len {
                plain.longest_len = block.longest_len;
                plain.longest_row = plain.rows + block.longest_at;
            }
            plain.rows += block.rows;
        }
        plain.blocks = blocks;
        plain
    }

    /// Follow the edits by rescanning only the blocks they touch. `None` when the edits do not
    /// fit the blocks, so the text has to be scanned again.
    fn after_splices(
        mut self,
        text: &Rope,
        row_splices: &[(usize, usize, usize, usize)],
    ) -> Option<Self> {
        let mut starts = Vec::with_capacity(self.blocks.len());
        let mut rows = 0;
        for block in &self.blocks {
            starts.push(rows);
            rows += block.rows;
        }
        if rows != self.rows {
            return None;
        }

        // From the last edit back: rows before an edit keep their old numbers, so the earlier
        // edits still find their blocks. The touched blocks become one dirty block.
        let mut dirty = vec![false; self.blocks.len()];
        for &(old_start, old_end, new_start, new_end) in row_splices.iter().rev() {
            if old_start > old_end || old_end >= self.rows || new_start > new_end {
                return None;
            }
            let first = starts
                .partition_point(|&start| start <= old_start)
                .checked_sub(1)?;
            let last = starts
                .partition_point(|&start| start <= old_end)
                .checked_sub(1)?;
            let old_rows: usize = self.blocks.get(first..=last)?.iter().map(|b| b.rows).sum();
            let rows =
                (old_rows + (new_end - new_start + 1)).checked_sub(old_end - old_start + 1)?;
            let block = PlainBlock {
                rows,
                longest_len: 0,
                longest_at: 0,
            };
            self.blocks.splice(first..=last, [block]);
            dirty.splice(first..=last, [true]);
            // A block left small by deletions takes in the next one, so blocks do not dwindle.
            if rows < PLAIN_BLOCK_ROWS / 2 && first + 1 < self.blocks.len() {
                let absorbed = self.blocks.remove(first + 1);
                dirty.remove(first + 1);
                self.blocks[first].rows += absorbed.rows;
            }
            starts.truncate(first + 1);
        }

        let mut blocks = Vec::with_capacity(self.blocks.len() + 1);
        let mut row = 0;
        for (block, dirty) in self.blocks.iter().zip(dirty) {
            if dirty {
                blocks.extend(Self::scan_blocks(text, row, Some(block.rows))?);
            } else {
                blocks.push(*block);
            }
            row += block.rows;
        }
        if row != text.offset_to_point(text.len()).row + 1 {
            return None;
        }
        Some(Self::from_blocks(blocks))
    }
}

/// Summary of a subtree of [`LineItem`]s, maintained incrementally by the [`SumTree`].
#[derive(Debug, Clone)]
pub(crate) struct LineSummary {
    /// Number of buffer lines.
    buffer_rows: usize,
    /// Number of wrap rows (sum of each line's `lines_len()`).
    wrap_rows: usize,
    /// Sum of byte lengths of the buffer lines (without the trailing `\n`).
    bytes: usize,
    /// Byte length of the longest line in this subtree.
    max_line_len: usize,
    /// Buffer row (relative to this subtree) of the first line achieving `max_line_len`.
    longest_row: usize,
    /// Intersection permits a constant-time no-op when every line retains its current breaks.
    valid_widths: WidthRange,
    /// Lowest generation of the lines, to find those still waiting to be wrapped.
    min_generation: u32,
}

impl sum_tree::Summary for LineSummary {
    type Context<'a> = &'a ();

    fn zero(_: &()) -> Self {
        LineSummary {
            buffer_rows: 0,
            wrap_rows: 0,
            bytes: 0,
            max_line_len: 0,
            longest_row: 0,
            valid_widths: WidthRange::all(),
            min_generation: u32::MAX,
        }
    }

    fn add_summary(&mut self, other: &Self, _: &()) {
        // Keep the leftmost row that achieves a strictly greater length
        if other.max_line_len > self.max_line_len {
            self.longest_row = self.buffer_rows + other.longest_row;
            self.max_line_len = other.max_line_len;
        }
        self.buffer_rows += other.buffer_rows;
        self.wrap_rows += other.wrap_rows;
        self.bytes += other.bytes;
        self.valid_widths.intersect(other.valid_widths);
        self.min_generation = self.min_generation.min(other.min_generation);
    }
}

impl sum_tree::Item for LineItem {
    type Summary = LineSummary;

    fn summary(&self, _: &()) -> LineSummary {
        LineSummary {
            buffer_rows: 1,
            wrap_rows: self.lines_len(),
            bytes: self.len(),
            max_line_len: self.len(),
            longest_row: 0,
            valid_widths: self.valid_widths,
            min_generation: self.generation,
        }
    }
}

/// Cursor dimension counting buffer rows.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct BufferRows(pub usize);

impl<'a> sum_tree::Dimension<'a, LineSummary> for BufferRows {
    fn zero(_: &()) -> Self {
        BufferRows(0)
    }

    fn add_summary(&mut self, summary: &'a LineSummary, _: &()) {
        self.0 += summary.buffer_rows;
    }
}

/// Cursor dimension counting wrap rows.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct WrapRows(pub usize);

impl<'a> sum_tree::Dimension<'a, LineSummary> for WrapRows {
    fn zero(_: &()) -> Self {
        WrapRows(0)
    }

    fn add_summary(&mut self, summary: &'a LineSummary, _: &()) {
        self.0 += summary.wrap_rows;
    }
}

/// Used to prepare the text with soft wrap to be get lines to displayed in the Editor.
///
/// After use lines to calculate the scroll size of the Editor.
pub(crate) struct TextWrapper {
    text: Rope,
    font: Font,
    font_size: Pixels,
    /// If is none, it means the text is not wrapped
    wrap_width: Option<Pixels>,
    wrapping_indent: WrappingIndent,
    /// Spaces per tab stop, so tabs are measured as they are drawn.
    tab_size: usize,
    /// The lines by split \n
    ///
    /// Empty while the text is not wrapped: every buffer line is then one row, and [`Self::plain`]
    /// answers the row queries from the rope, so a large file does not keep a [`LineItem`] per line.
    pub(crate) lines: SumTree<LineItem>,
    /// Row count and longest line while the text is not wrapped; None until they are computed.
    plain: Option<PlainLines>,

    inline_metrics: Rc<[(Range<usize>, Pixels)]>,
    /// Sorted, disjoint ranges drawn in another weight or style than `font`.
    font_spans: Rc<[FontSpan]>,
    /// Exact native widths avoid reshaping the same prefix when a drag crosses wrap thresholds.
    width_measurements: Rc<std::cell::RefCell<WidthMeasurements>>,
    /// Bumped whenever the lines are wrapped again.
    version: usize,
    /// Raised by a font change, and by a width change that moves some line's breaks; see
    /// [`LineItem::generation`]. It cannot wrap in practice: that takes four billion such changes.
    generation: u32,
    /// The generation the current font came with. A line with a lower one was measured in an
    /// older font, so its [`LineItem::valid_widths`] don't count.
    font_generation: u32,
    /// Whether the font measures printable ASCII by lookup; `None` until first needed.
    monospace: Option<Option<Rc<MonospaceWidths>>>,
    scratch: WrapScratch,
    char_widths: CharWidths,
    /// Lets tests compare the summed-width path with the shaped one.
    #[cfg(test)]
    fast_non_ascii: bool,
    _initialized: bool,
}

#[allow(unused)]
impl TextWrapper {
    pub(crate) fn new(font: Font, font_size: Pixels, wrap_width: Option<Pixels>) -> Self {
        Self {
            text: Rope::new(),
            font,
            font_size,
            wrap_width,
            wrapping_indent: WrappingIndent::default(),
            tab_size: TabSize::default().tab_size,
            lines: SumTree::new(&()),
            plain: None,
            inline_metrics: Rc::from([]),
            font_spans: Rc::from([]),
            width_measurements: Rc::default(),
            version: 0,
            generation: 0,
            font_generation: 0,
            monospace: None,
            scratch: WrapScratch::default(),
            char_widths: CharWidths::default(),
            #[cfg(test)]
            fast_non_ascii: true,
            _initialized: false,
        }
    }

    /// Whether the text has been shaped once, which happens at the first layout.
    #[inline]
    pub(crate) fn is_prepared(&self) -> bool {
        self._initialized
    }

    #[inline]
    pub(crate) fn set_default_text(&mut self, text: &Rope) {
        self.text = text.clone();
        // Rows wrapped before the first layout (turning soft wrap on, say) were for the old text.
        // Kept, they would outlive it: the first layout of a shorter text replaces only as many
        // rows as the new text has, and its lines are then read past their end.
        if !self._initialized {
            self.lines = SumTree::new(&());
            self.plain = None;
            self.version = self.version.wrapping_add(1);
        }
    }

    /// Get reference to the rope text.
    #[inline]
    pub(crate) fn text(&self) -> &Rope {
        &self.text
    }

    /// Get the total number of lines including wrapped lines.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        if self.is_plain() {
            return self.plain_rows();
        }
        self.lines.summary().wrap_rows
    }

    /// Whether the row queries are answered from the rope: the text is not wrapped and `lines`
    /// was not built. Updates leave `lines` empty while the text is not wrapped.
    #[inline]
    fn is_plain(&self) -> bool {
        self.wrap_width.is_none() && self.lines.is_empty()
    }

    #[inline]
    fn plain_rows(&self) -> usize {
        self.plain.as_ref().map_or(0, |plain| plain.rows)
    }

    /// A number that changes whenever the lines are wrapped again.
    #[inline]
    pub(crate) fn version(&self) -> usize {
        self.version
    }

    /// Get the total number of buffer lines.
    #[inline]
    pub(crate) fn lines_count(&self) -> usize {
        if self.is_plain() {
            return self.plain_rows();
        }
        self.lines.summary().buffer_rows
    }

    /// Get the 0-based row index of the longest line (by byte length).
    #[inline]
    pub(crate) fn longest_row(&self) -> usize {
        if self.is_plain() {
            return self.plain.as_ref().map_or(0, |plain| plain.longest_row);
        }
        self.lines.summary().longest_row
    }

    /// Get the line item by buffer row index.
    ///
    /// Borrowed from `lines` when the text is wrapped; made from the rope when it is not.
    #[inline]
    pub(crate) fn line(&self, row: usize) -> Option<Cow<'_, LineItem>> {
        if self.is_plain() {
            if row >= self.plain_rows() {
                return None;
            }
            return Some(Cow::Owned(LineItem::unwrapped(
                self.text.line_len(row),
                self.generation,
            )));
        }
        let mut cursor = self.lines.cursor::<BufferRows>(&());
        cursor.seek(&BufferRows(row), Bias::Right);
        cursor.item().map(Cow::Borrowed)
    }

    /// Iterate buffer lines in order.
    #[cfg(test)]
    pub(crate) fn iter_lines(&self) -> impl Iterator<Item = Cow<'_, LineItem>> {
        (0..self.lines_count()).filter_map(move |row| self.line(row))
    }

    /// First wrap row of buffer line `row`. Returns the total wrap row count if `row` is
    /// out of range.
    pub(crate) fn buffer_line_to_first_wrap_row(&self, row: usize) -> usize {
        if self.is_plain() {
            return row.min(self.plain_rows());
        }
        let mut cursor = self.lines.cursor::<Dimensions<BufferRows, WrapRows>>(&());
        cursor.seek(&BufferRows(row), Bias::Right);
        cursor.start().1.0
    }

    /// Wrap row range of buffer line `row`.
    pub(crate) fn buffer_line_to_wrap_row_range(&self, row: usize) -> Range<usize> {
        if self.is_plain() {
            let rows = self.plain_rows();
            return if row < rows { row..row + 1 } else { rows..rows };
        }
        let mut cursor = self.lines.cursor::<Dimensions<BufferRows, WrapRows>>(&());
        cursor.seek(&BufferRows(row), Bias::Right);
        let start = cursor.start().1.0;
        let len = cursor.item().map(|l| l.lines_len()).unwrap_or(0);
        start..start + len
    }

    /// Buffer line containing wrap row `wrap_row`, clamped to the last line.
    pub(crate) fn wrap_row_to_buffer_line(&self, wrap_row: usize) -> usize {
        if self.is_plain() {
            return wrap_row.min(self.plain_rows().saturating_sub(1));
        }
        let mut cursor = self.lines.cursor::<Dimensions<WrapRows, BufferRows>>(&());
        cursor.seek(&WrapRows(wrap_row), Bias::Right);
        match cursor.item() {
            Some(_) => cursor.start().1.0,
            None => self.lines_count().saturating_sub(1),
        }
    }

    pub(crate) fn wrap_width(&self) -> Option<Pixels> {
        self.wrap_width
    }

    pub(crate) fn font(&self) -> (&Font, Pixels) {
        (&self.font, self.font_size)
    }

    /// Wrap the next whole-text update at `wrap_width`, leaving the current rows as they are.
    /// Ignored when the text is not wrapped.
    pub(crate) fn prepare_wrap_width(&mut self, wrap_width: Pixels) {
        if self.wrap_width.is_some() {
            self.wrap_width = Some(wrap_width);
        }
    }

    /// Wrap every line at `wrap_width` now. The same width changes nothing, and leaves the lines
    /// still waiting to wrap to the frames that wrap them.
    pub(crate) fn set_wrap_width(&mut self, wrap_width: Option<Pixels>, cx: &mut App) {
        if wrap_width == self.wrap_width {
            return;
        }
        self.begin_wrap_width(wrap_width, cx);
        self.wrap_stale_rows(0..self.lines_count(), None, cx);
    }

    /// Take `wrap_width` as the width to wrap at, and leave the lines whose breaks may change
    /// to [`Self::wrap_stale_rows`]. Until then they keep their rows, which stand as estimates.
    ///
    /// Unwrapping, and wrapping a text that has had no layout yet, is done at once.
    pub(crate) fn begin_wrap_width(&mut self, wrap_width: Option<Pixels>, cx: &mut App) {
        if wrap_width == self.wrap_width {
            return;
        }

        let was_wrapped = self.wrap_width.is_some();
        self.wrap_width = wrap_width;
        let Some(width) = wrap_width.filter(|_| self._initialized) else {
            let text = self.text.clone();
            self.update_wrapped(&text, &(0..text.len()), &text, Reuse::Nothing, cx);
            return;
        };
        if !was_wrapped {
            // An unwrapped line fits every width; it must fit none to be wrapped. Until it is,
            // its rows are estimated from its length, so that the text has about its height.
            let bytes_per_row = self.estimated_bytes_per_row(width, cx);
            // The unwrapped text kept no line items (see `plain`), so they are made from the rope.
            let lines = LinesFrom::new(&self.text, 0)
                .map(|(line_start, line)| LineItem {
                    len: line.len(),
                    indent: 0,
                    wrapped_lines: estimated_rows(
                        &self.text,
                        line_start,
                        line.len(),
                        bytes_per_row,
                    ),
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: self.generation,
                })
                .collect::<Vec<_>>();
            self.lines = SumTree::from_iter(lines, &());
            self.plain = None;
            self.version = self.version.wrapping_add(1);
        } else if self.lines.summary().valid_widths.contains(width) {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// About how many bytes of text fill a row `width` wide: the width of `0` stands for a
    /// character's.
    fn estimated_bytes_per_row(&self, width: Pixels, cx: &App) -> usize {
        let text_system = cx.text_system();
        let char_width = text_system
            .ch_width(text_system.resolve_font(&self.font), self.font_size)
            .unwrap_or(self.font_size.half());
        if char_width <= px(0.) {
            return usize::MAX;
        }
        ((width / char_width).floor() as usize).max(1)
    }

    /// Whether some line still waits to be wrapped at the current width and font.
    pub(crate) fn has_stale_rows(&self) -> bool {
        self.lines.summary().min_generation < self.generation
    }

    /// Whether some line of `rows` still waits to be wrapped at the current width and font.
    pub(crate) fn has_stale_rows_in(&self, rows: Range<usize>) -> bool {
        self.has_stale_rows()
            && self
                .next_stale_row(rows.start)
                .is_some_and(|row| row < rows.end)
    }

    /// The first row from `row` on that still waits to be wrapped at the current width and font.
    fn next_stale_row(&self, row: usize) -> Option<usize> {
        let generation = self.generation;
        let mut cursor = self.lines.cursor::<BufferRows>(&());
        cursor.seek(&BufferRows(row), Bias::Right);
        if cursor.item()?.generation >= generation {
            cursor.search_forward(|summary: &LineSummary| summary.min_generation < generation);
        }
        cursor.item().map(|_| cursor.start().0)
    }

    /// Wrap at the current width and font the lines of `rows` that still wait to be, in order,
    /// until `deadline` passes, one line at least. A line whose breaks stay the same is only
    /// marked as wrapped.
    ///
    /// Returns the row to continue from: `rows.end` once no line of `rows` waits.
    pub(crate) fn wrap_stale_rows(
        &mut self,
        rows: Range<usize>,
        deadline: Option<Instant>,
        cx: &mut App,
    ) -> usize {
        let end = rows.end.min(self.lines_count());
        let Some(wrap_width) = self.wrap_width else {
            return rows.end;
        };
        if !self.has_stale_rows_in(rows.start..end) {
            return rows.end;
        }

        let generation = self.generation;
        let font_generation = self.font_generation;
        let wrapping_indent = self.wrapping_indent;
        let text = self.text.clone();
        // Runs of consecutive lines, from their first row, with their new items.
        let mut runs: Vec<(usize, Vec<LineItem>)> = Vec::new();
        let mut rewrapped = false;
        let stopped_at = self.with_wrap_line(Reuse::Measurements, cx, |this, wrap_line| {
            let mut row = rows.start;
            let mut started = false;
            while let Some(first) = this.next_stale_row(row).filter(|&first| first < end) {
                let mut items = Vec::new();
                let mut lines = LinesFrom::new(&text, first);
                let mut cursor = this.lines.cursor::<BufferRows>(&());
                cursor.seek(&BufferRows(first), Bias::Right);
                row = first;
                while let Some(line) = cursor.item()
                    && row < end
                    && line.generation < generation
                {
                    if started && deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                        runs.push((first, items));
                        return row;
                    }
                    started = true;
                    let (line_start, line_str) =
                        lines.next().unwrap_or((text.len(), Cow::Borrowed("")));
                    let keeps_breaks = line.generation >= font_generation
                        && line.valid_widths.contains(wrap_width);
                    items.push(if keeps_breaks {
                        LineItem {
                            generation,
                            ..line.clone()
                        }
                    } else {
                        rewrapped = true;
                        Self::wrap_line_item(
                            Some(wrap_width),
                            wrapping_indent,
                            &line_str,
                            line_start,
                            line.direction,
                            generation,
                            wrap_line,
                        )
                    });
                    row += 1;
                    cursor.next();
                }
                runs.push((first, items));
            }
            rows.end
        });

        let mut cursor = self.lines.cursor::<BufferRows>(&());
        let mut new_tree = SumTree::new(&());
        for (first, items) in runs {
            new_tree.append(cursor.slice(&BufferRows(first), Bias::Right), &());
            cursor.seek_forward(&BufferRows(first + items.len()), Bias::Right);
            new_tree.extend(items, &());
        }
        new_tree.append(cursor.suffix(), &());
        drop(cursor);
        self.lines = new_tree;
        // Lines only marked as wrapped keep their rows.
        if rewrapped {
            self.version = self.version.wrapping_add(1);
        }
        stopped_at
    }

    pub(crate) fn set_wrapping_indent(&mut self, wrapping_indent: WrappingIndent, cx: &mut App) {
        if wrapping_indent == self.wrapping_indent {
            return;
        }

        self.wrapping_indent = wrapping_indent;
        self.update_all(&self.text.clone(), cx);
    }

    /// Returns whether the tab size changed, and so the wrapping.
    pub(crate) fn set_tab_size(&mut self, tab_size: usize, cx: &mut App) -> bool {
        if tab_size == self.tab_size {
            return false;
        }

        self.tab_size = tab_size;
        self.char_widths.clear();
        self.update_all(&self.text.clone(), cx);
        true
    }

    #[cfg(test)]
    pub(super) fn set_fast_non_ascii(&mut self, enabled: bool) {
        self.fast_non_ascii = enabled;
    }

    /// Wrap every line in `font` now. The same font changes nothing, and leaves the lines still
    /// waiting to wrap to the frames that wrap them.
    pub(crate) fn set_font(&mut self, font: Font, font_size: Pixels, cx: &mut App) {
        if self.font.eq(&font) && self.font_size == font_size {
            return;
        }
        self.begin_font(font, font_size, cx);
        self.wrap_stale_rows(0..self.lines_count(), None, cx);
    }

    /// Take `font` as the font to wrap in, and leave every line to [`Self::wrap_stale_rows`].
    /// Until then they keep their rows, which stand as estimates.
    ///
    /// A text that is not wrapped, or has had no layout yet, is updated at once.
    pub(crate) fn begin_font(&mut self, font: Font, font_size: Pixels, cx: &mut App) {
        if self.font.eq(&font) && self.font_size == font_size {
            return;
        }

        self.font = font;
        self.font_size = font_size;
        self.monospace = None;
        self.char_widths.clear();
        if !self._initialized || self.wrap_width.is_none() {
            self.update_all(&self.text.clone(), cx);
            return;
        }
        self.width_measurements.borrow_mut().clear();
        self.generation = self.generation.wrapping_add(1);
        self.font_generation = self.generation;
    }

    pub(crate) fn prepare_if_need(&mut self, text: &Rope, cx: &mut App) -> bool {
        if self._initialized {
            return false;
        }
        self._initialized = true;
        // The first layout wraps `text` from scratch, whatever rows were made before it.
        self.lines = SumTree::new(&());
        self.plain = None;
        self.text = text.clone();
        self.update_all(text, cx);
        true
    }

    /// Update the text wrapper and recalculate the wrapped lines.
    ///
    /// If the `text` is the same as the current text, do nothing.
    ///
    /// - `changed_text`: The text [`Rope`] that has changed.
    /// - `range`: The `selected_range` before change.
    /// - `new_text`: The inserted text.
    /// - `force`: Whether to force the update, if false, the update will be skipped if the text is the same.
    /// - `cx`: The application context.
    pub(crate) fn update(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        new_text: &Rope,
        cx: &mut App,
    ) {
        self.update_wrapped(changed_text, range, new_text, Reuse::Nothing, cx);
    }

    /// Update the text wrapper for a sorted, disjoint batch of `(pre_edit_range, inserted_len)`
    /// edits in a single wrap setup and single `SumTree` pass.
    pub(crate) fn update_batch(
        &mut self,
        old_text: &Rope,
        changed_text: &Rope,
        edits: &[(Range<usize>, usize)],
        cx: &mut App,
    ) {
        if edits.is_empty() {
            return;
        }
        let buffer_line_count = self.lines_count();
        let old_len = old_text.len();
        let new_len = changed_text.len();
        // For many closely spaced matches, wrapping the intervening text
        // once costs less than walking and splicing the tree for every hit.
        // Only the wrap projection is combined. Folds, annotations and undo
        // still see all the individual edit ranges.
        let span;
        let range = edits[0].0.start..edits[edits.len() - 1].0.end;
        let edits = if edits.len() > 32 && range.len() <= 64 * edits.len() {
            let unchanged = old_len - range.len();
            span = [(range, new_len - unchanged)];
            &span[..]
        } else {
            edits
        };
        let mut byte_delta: isize = 0;
        let mut row_splices: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(edits.len());

        for (range, inserted_len) in edits {
            let old_start_row = old_text
                .offset_to_point(range.start.min(old_len))
                .row
                .min(buffer_line_count.saturating_sub(1));
            let old_end_row = old_text
                .offset_to_point(range.end.min(old_len))
                .row
                .min(buffer_line_count.saturating_sub(1));
            let new_start = range.start.saturating_add_signed(byte_delta).min(new_len);
            let new_end = (new_start + *inserted_len).min(new_len);
            let new_start_row = changed_text.offset_to_point(new_start).row;
            let new_end_row = changed_text.offset_to_point(new_end).row;
            byte_delta += *inserted_len as isize - range.len() as isize;

            if let Some(last) = row_splices.last_mut()
                && (old_start_row <= last.1.saturating_add(1)
                    || new_start_row <= last.3.saturating_add(1))
            {
                last.1 = last.1.max(old_end_row);
                last.3 = last.3.max(new_end_row);
            } else {
                row_splices.push((old_start_row, old_end_row, new_start_row, new_end_row));
            }
        }

        self.with_wrap_line(Reuse::Nothing, cx, |this, wrap_line| {
            this.splice_row_ranges(changed_text, &row_splices, wrap_line);
        });
    }

    fn update_wrapped(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        new_text: &Rope,
        reuse: Reuse,
        cx: &mut App,
    ) {
        self.update_wrapped_ranges(
            changed_text,
            &[(range.clone(), new_text.clone())],
            reuse,
            cx,
        );
    }

    /// [`Self::update_wrapped`] for several disjoint edits in order, sharing one setup.
    fn update_wrapped_ranges(
        &mut self,
        changed_text: &Rope,
        edits: &[(Range<usize>, Rope)],
        reuse: Reuse,
        cx: &mut App,
    ) {
        self.with_wrap_line(reuse, cx, |this, wrap_line| {
            for (range, new_text) in edits {
                this.update_lines(changed_text, range, new_text, false, wrap_line);
            }
        });
    }

    fn with_wrap_line<R>(
        &mut self,
        reuse: Reuse,
        cx: &mut App,
        f: impl FnOnce(&mut Self, &mut dyn FnMut(&str, Pixels, usize) -> MeasuredWrap) -> R,
    ) -> R {
        let mut line_wrapper = cx
            .text_system()
            .line_wrapper(self.font.clone(), self.font_size);
        let metrics = self.inline_metrics.clone();
        let spans = self.font_spans.clone();
        let measurements = self.width_measurements.clone();
        if reuse == Reuse::Nothing {
            measurements.borrow_mut().clear();
        }
        let text_system = gpui::WindowTextSystem::new(cx.text_system().clone());
        let font = self.font.clone();
        let font_size = self.font_size;
        let wrapping_indent = self.wrapping_indent;
        let tab_stop = tab_stop_width(&text_system, &font, font_size, self.tab_size);
        let layout = |text: &str| {
            text_system.layout_line(
                text,
                font_size,
                &[gpui::TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: gpui::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
        };
        let shaped = |text: &str| expanded_width(&layout(text), text, tab_stop);
        // `text` starts at buffer offset `start` and is drawn in `spans` where they cover it.
        let styled = |text: &str, start: usize, spans: &[FontSpan]| {
            let mut runs = Vec::with_capacity(spans.len() * 2 + 1);
            let mut offset = 0;
            let mut run = |len: usize, font: Font| {
                if len > 0 {
                    runs.push(gpui::TextRun {
                        len,
                        font,
                        color: gpui::black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    });
                }
            };
            for span in spans {
                let from = span.range.start.saturating_sub(start).min(text.len());
                let to = span.range.end.saturating_sub(start).min(text.len());
                if from >= to || from < offset {
                    continue;
                }
                run(from - offset, font.clone());
                run(to - from, span.font(&font));
                offset = to;
            }
            run(text.len() - offset, font.clone());
            let layout = text_system.layout_line(text, font_size, &runs, None);
            expanded_width(&layout, text, tab_stop)
        };
        let cached = |text: &str| measurements.borrow_mut().measure(text, || shaped(text));
        let glyph_starts = |text: &str| {
            let layout = layout(text);
            let glyphs = layout.runs.iter().flat_map(|run| &run.glyphs);
            let mut starts = Vec::with_capacity(text.len() + 1);
            starts.extend(glyphs.map(|glyph| glyph.position.x));
            starts.push(layout.width);
            starts
        };
        // Only wrapping measures text, so an unwrapped editor never pays for the detection.
        let monospace = if self.wrap_width.is_some() {
            if self.monospace.is_none() {
                self.monospace = Some(MonospaceWidths::cached(
                    &font,
                    font_size,
                    glyph_starts,
                    shaped,
                    cx,
                ));
            }
            self.monospace.clone().flatten()
        } else {
            None
        };
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut char_widths = std::mem::take(&mut self.char_widths);
        #[cfg(test)]
        let fast_non_ascii = self.fast_non_ascii;
        let mut wrap_line = |line_str: &str, wrap_width: Pixels, line_start: usize| {
            let mut fragments = Vec::new();
            let mut offset = 0;
            let mut inlays = Vec::new();
            let mut has_elements = false;
            // An inlay, whose range is empty, may sit at either end of the line.
            let first = metrics.partition_point(|(r, _)| r.end < line_start);
            for (range, width) in &metrics[first..] {
                if range.start > line_start + line_str.len() {
                    break;
                }
                if range.start < line_start || range.end > line_start + line_str.len() {
                    continue;
                }
                let range = range.start - line_start..range.end - line_start;
                if !line_str.is_char_boundary(range.start) || !line_str.is_char_boundary(range.end)
                {
                    continue;
                }
                if range.is_empty() {
                    inlays.push((range.start, *width));
                } else {
                    has_elements = true;
                }
                if offset < range.start {
                    fragments.push(LineFragment::text(&line_str[offset..range.start]));
                }
                fragments.push(LineFragment::element(*width, range.len()));
                offset = range.end;
            }
            if !has_elements {
                // A line drawn partly in another weight or style, or with inlays between its
                // characters, is measured as drawn. The shortcuts below, and the cache, know
                // only the wrapper's font and the text.
                let line_end = line_start + line_str.len();
                let first = spans.partition_point(|span| span.range.end <= line_start);
                let last = spans.partition_point(|span| span.range.start < line_end);
                let line_spans = &spans[first..last.max(first)];
                if (!line_spans.is_empty() || !inlays.is_empty()) && !line_str.is_empty() {
                    return measured_wrap_ranges(
                        line_str,
                        wrap_width,
                        wrapping_indent,
                        &mut scratch,
                        |range| {
                            // The text between two inlays is drawn as its own piece, with
                            // its own tab stops. An inlay at a wrap boundary starts the next
                            // row.
                            let mut width = px(0.);
                            let mut start = range.start;
                            for &(at, inlay_width) in &inlays {
                                if at < range.start {
                                    continue;
                                }
                                if at > range.end || (at == range.end && at < line_str.len()) {
                                    break;
                                }
                                if start < at {
                                    width += styled(
                                        &line_str[start..at],
                                        line_start + start,
                                        line_spans,
                                    );
                                    start = at;
                                }
                                width += inlay_width;
                            }
                            if start < range.end {
                                width += styled(
                                    &line_str[start..range.end],
                                    line_start + start,
                                    line_spans,
                                );
                            }
                            width
                        },
                    );
                }
                if let Some(monospace) = &monospace
                    && is_printable_ascii(line_str)
                {
                    return monospace_wrap(
                        line_str,
                        wrap_width,
                        wrapping_indent,
                        &mut scratch,
                        monospace,
                        cached,
                    );
                }
                #[cfg(test)]
                let fast = fast_non_ascii;
                #[cfg(not(test))]
                let fast = true;
                if fast
                    && let Some(monospace) = &monospace
                    && let Some(widths) = char_widths.line_widths(
                        line_str,
                        monospace,
                        tab_stop,
                        &mut |text: &str| shaped(text),
                        &mut |text: &str| glyph_starts(text),
                    )
                {
                    return fast_wrap(
                        line_str,
                        wrap_width,
                        wrapping_indent,
                        &mut scratch,
                        &widths,
                        cached,
                    );
                }
                return measured_wrap(line_str, wrap_width, wrapping_indent, &mut scratch, cached);
            }
            if offset < line_str.len() {
                fragments.push(LineFragment::text(&line_str[offset..]));
            }
            // Inline element widths retain the original wrapper; no safe interval is inferred.
            MeasuredWrap::uncached(
                line_wrapper
                    .wrap_line(&fragments, wrap_width, gpui::IndentAdjustment::SameIndent)
                    .collect(),
            )
        };
        let result = f(self, &mut wrap_line);
        drop(wrap_line);
        scratch.release_excess();
        self.scratch = scratch;
        char_widths.release_excess();
        self.char_widths = char_widths;
        result
    }

    pub(crate) fn adjust_inline_metrics(&mut self, range: &Range<usize>, new_len: usize) {
        if self.inline_metrics.is_empty() {
            return;
        }
        let shift = new_len as isize - range.len() as isize;
        self.inline_metrics = self
            .inline_metrics
            .iter()
            .filter_map(|(token, width)| {
                if token.start < range.end && range.start < token.end {
                    return None;
                }
                let token = if token.start >= range.end {
                    token.start.checked_add_signed(shift)?..token.end.checked_add_signed(shift)?
                } else {
                    token.clone()
                };
                Some((token, *width))
            })
            .collect();
    }

    pub(crate) fn adjust_inline_metrics_batch(&mut self, edits: &[(Range<usize>, usize)]) {
        if self.inline_metrics.is_empty() || edits.is_empty() {
            return;
        }
        if edits.len() == 1 {
            self.adjust_inline_metrics(&edits[0].0, edits[0].1);
            return;
        }
        let prefix = crate::input::decorations::prefix_deltas(edits);
        self.inline_metrics = self
            .inline_metrics
            .iter()
            .filter_map(|(token, width)| {
                let ix = edits.partition_point(|(r, _)| r.end <= token.start);
                if let Some((r, _)) = edits.get(ix)
                    && r.start < token.end
                {
                    return None;
                }
                let shift = prefix[ix];
                let token =
                    token.start.checked_add_signed(shift)?..token.end.checked_add_signed(shift)?;
                Some((token, *width))
            })
            .collect();
    }

    pub(crate) fn set_inline_metrics(
        &mut self,
        metrics: Rc<[(Range<usize>, Pixels)]>,
        cx: &mut App,
    ) {
        if self.inline_metrics == metrics {
            return;
        }
        // Only rows whose element geometry changed need another wrap pass.
        let mut affected = Vec::new();
        let (mut old, mut new) = (
            self.inline_metrics.iter().peekable(),
            metrics.iter().peekable(),
        );
        while old.peek().is_some() || new.peek().is_some() {
            match (old.peek(), new.peek()) {
                (Some(a), Some(b)) if a == b => {
                    old.next();
                    new.next();
                }
                (Some(a), Some(b)) if a.0.start <= b.0.start => {
                    affected.push(a.0.clone());
                    old.next();
                }
                (Some(_), Some(b)) | (None, Some(b)) => {
                    affected.push(b.0.clone());
                    new.next();
                }
                (Some(a), None) => {
                    affected.push(a.0.clone());
                    old.next();
                }
                (None, None) => break,
            }
        }
        self.inline_metrics = metrics;
        let text = self.text.clone();
        let mut rows: Vec<usize> = affected
            .iter()
            .map(|r| text.offset_to_point(r.start.min(text.len())).row)
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let edits: Vec<(Range<usize>, Rope)> = rows
            .into_iter()
            .map(|row| {
                let range = text.line_start_offset(row)..text.line_end_offset(row);
                let new_text = Rope::from(text.slice(range.clone()));
                (range, new_text)
            })
            .collect();
        // The font is unchanged, so the cached plain widths stay valid.
        self.update_wrapped_ranges(&text, &edits, Reuse::Measurements, cx);
    }

    /// Move the font spans over an edit of `range` into `new_len` bytes, the way text
    /// decorations move, so that only spans their owner changes need another wrap.
    pub(crate) fn adjust_font_spans(&mut self, range: &Range<usize>, new_len: usize) {
        if self.font_spans.is_empty() {
            return;
        }
        self.font_spans = self
            .font_spans
            .iter()
            .filter_map(|span| {
                let range =
                    crate::input::decorations::adjust_range_for_edit(&span.range, range, new_len);
                (!range.is_empty()).then(|| FontSpan {
                    range,
                    ..span.clone()
                })
            })
            .collect();
    }

    pub(crate) fn adjust_font_spans_batch(&mut self, edits: &[(Range<usize>, usize)]) {
        if self.font_spans.is_empty() || edits.is_empty() {
            return;
        }
        if edits.len() == 1 {
            self.adjust_font_spans(&edits[0].0, edits[0].1);
            return;
        }
        let prefix = crate::input::decorations::prefix_deltas(edits);
        self.font_spans = self
            .font_spans
            .iter()
            .filter_map(|span| {
                let range =
                    crate::input::decorations::adjust_range_for_edits(&span.range, edits, &prefix);
                (!range.is_empty()).then(|| FontSpan {
                    range,
                    ..span.clone()
                })
            })
            .collect();
    }

    /// Set the ranges drawn in another weight or style than the font, sorted and disjoint,
    /// and wrap again the lines whose spans changed.
    pub(crate) fn set_font_spans(&mut self, spans: Rc<[FontSpan]>, cx: &mut App) {
        if self.font_spans == spans {
            return;
        }
        let old = std::mem::replace(&mut self.font_spans, spans);
        // Before the first layout there are no rows yet; that layout wraps with the spans.
        if !self._initialized || self.wrap_width.is_none() {
            return;
        }
        // The spans in only one of the two lists are the ones that changed.
        let new = self.font_spans.clone();
        let (mut old, mut new) = (old.iter().peekable(), new.iter().peekable());
        let text = self.text.clone();
        let mut rows: Vec<Range<usize>> = Vec::new();
        loop {
            let changed = match (old.peek(), new.peek()) {
                (Some(a), Some(b)) if a == b => {
                    old.next();
                    new.next();
                    continue;
                }
                (Some(a), Some(b)) if a.range.start <= b.range.start => old.next(),
                (_, Some(_)) => new.next(),
                (Some(_), None) => old.next(),
                (None, None) => break,
            };
            let Some(span) = changed else { break };
            let start = text.offset_to_point(span.range.start.min(text.len())).row;
            let end = text.offset_to_point(span.range.end.min(text.len())).row + 1;
            rows.push(start..end);
        }
        rows.sort_unstable_by_key(|rows| rows.start);
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(rows.len());
        for row in rows {
            match merged.last_mut() {
                Some(last) if last.end >= row.start => last.end = last.end.max(row.end),
                _ => merged.push(row),
            }
        }
        let edits: Vec<(Range<usize>, Rope)> = merged
            .into_iter()
            .map(|rows| {
                let range = text.line_start_offset(rows.start)..text.line_end_offset(rows.end - 1);
                let new_text = Rope::from(text.slice(range.clone()));
                (range, new_text)
            })
            .collect();
        // The font is unchanged, so the cached plain widths stay valid.
        self.update_wrapped_ranges(&text, &edits, Reuse::Measurements, cx);
    }

    /// Keep the existing synthetic edit tests independent of native glyph measurement.
    #[cfg(test)]
    fn _update<F>(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        new_text: &Rope,
        wrap_line: &mut F,
    ) where
        F: FnMut(&str, Pixels, usize) -> Vec<gpui::Boundary>,
    {
        self.update_lines(
            changed_text,
            range,
            new_text,
            false,
            &mut |text, width, start| MeasuredWrap::uncached(wrap_line(text, width, start)),
        );
    }

    fn wrap_line_item<F>(
        wrap_width: Option<Pixels>,
        wrapping_indent: WrappingIndent,
        line_str: &str,
        line_start: usize,
        known_direction: LineDirection,
        generation: u32,
        wrap_line: &mut F,
    ) -> LineItem
    where
        F: FnMut(&str, Pixels, usize) -> MeasuredWrap + ?Sized,
    {
        let mut wrapped_lines = SmallVec::<[Range<usize>; 1]>::new();
        let mut prev_boundary_ix = 0;
        let mut indent_chars = 0;
        let mut valid_widths = WidthRange::all();

        // If wrap_width is Pixels::MAX, skip wrapping to disable word wrap
        if let Some(wrap_width) = wrap_width {
            match wrapping_indent {
                WrappingIndent::Same => {
                    // Here only have wrapped line, if there is no wrap meet, the `line_wraps`
                    // result will empty.
                    let measured = wrap_line(line_str, wrap_width, line_start);
                    valid_widths.intersect(measured.valid_widths);
                    for boundary in measured.boundaries {
                        wrapped_lines.push(prev_boundary_ix..boundary.ix);
                        prev_boundary_ix = boundary.ix;
                        indent_chars = boundary.next_indent;
                    }
                }
                WrappingIndent::None => {
                    // The first visual line keeps the line's leading indentation, so it is
                    // wrapped as is.
                    let boundaries = wrap_line(line_str, wrap_width, line_start);
                    valid_widths.intersect(boundaries.valid_widths);
                    if let Some(first_ix) = boundaries.boundaries.first().map(|b| b.ix) {
                        wrapped_lines.push(prev_boundary_ix..first_ix);
                        prev_boundary_ix = first_ix;

                        let continuation =
                            wrap_line(&line_str[first_ix..], wrap_width, line_start + first_ix);
                        valid_widths.intersect(continuation.valid_widths);
                        for boundary in continuation.boundaries {
                            let ix = first_ix + boundary.ix;
                            wrapped_lines.push(prev_boundary_ix..ix);
                            prev_boundary_ix = ix;
                        }
                    }
                }
            }
        }

        // Rest of the line
        if prev_boundary_ix < line_str.len() || prev_boundary_ix == 0 {
            wrapped_lines.push(prev_boundary_ix..line_str.len());
        }

        LineItem {
            len: line_str.len(),
            indent: indent_chars as u16,
            direction: LineDirection::new(line_str, &wrapped_lines, known_direction),
            wrapped_lines,
            valid_widths,
            generation,
        }
    }

    /// Splice several sorted, disjoint `(old_start_row, old_end_row, new_start_row, new_end_row)`
    /// edits into `self.lines` in a single forward `SumTree` pass.
    fn splice_row_ranges<F>(
        &mut self,
        changed_text: &Rope,
        row_splices: &[(usize, usize, usize, usize)],
        wrap_line: &mut F,
    ) where
        F: FnMut(&str, Pixels, usize) -> MeasuredWrap + ?Sized,
    {
        if self.wrap_width.is_none() {
            self.update_plain(changed_text, row_splices);
            return;
        }
        self.plain = None;
        let wrap_width = self.wrap_width;
        let wrapping_indent = self.wrapping_indent;
        let generation = self.generation;

        if self.lines.is_empty() {
            let last_row = changed_text.offset_to_point(changed_text.len()).row;
            let mut new_lines = Vec::with_capacity(last_row + 1);
            let mut lines = LinesFrom::new(changed_text, 0);
            for _ in 0..=last_row {
                let (line_start, line_str) = lines
                    .next()
                    .unwrap_or((changed_text.len(), Cow::Borrowed("")));
                new_lines.push(Self::wrap_line_item(
                    wrap_width,
                    wrapping_indent,
                    &line_str,
                    line_start,
                    LineDirection::Unknown,
                    generation,
                    wrap_line,
                ));
            }
            self.lines = SumTree::from_iter(new_lines, &());
        } else {
            let mut cursor = self.lines.cursor::<BufferRows>(&());
            let mut new_tree = SumTree::new(&());
            for &(old_start_row, old_end_row, new_start_row, new_end_row) in row_splices {
                new_tree.append(cursor.slice(&BufferRows(old_start_row), Bias::Right), &());
                cursor.seek_forward(&BufferRows(old_end_row + 1), Bias::Right);

                let mut new_lines =
                    Vec::with_capacity(new_end_row.saturating_sub(new_start_row) + 1);
                let mut lines = LinesFrom::new(changed_text, new_start_row);
                for _ in new_start_row..=new_end_row {
                    let (line_start, line_str) = lines
                        .next()
                        .unwrap_or((changed_text.len(), Cow::Borrowed("")));
                    new_lines.push(Self::wrap_line_item(
                        wrap_width,
                        wrapping_indent,
                        &line_str,
                        line_start,
                        LineDirection::Unknown,
                        generation,
                        wrap_line,
                    ));
                }
                new_tree.extend(new_lines, &());
            }
            new_tree.append(cursor.suffix(), &());
            drop(cursor);
            self.lines = new_tree;
        }

        self.text = changed_text.clone();
        self.version = self.version.wrapping_add(1);
    }

    /// Splice changed rows into the sole display map, retaining valid rows on full width passes.
    ///
    /// Layout passes `reuse_rows` false: width and font changes go through
    /// [`Self::wrap_stale_rows`].
    /// The tests pass true to check each line's `valid_widths` against wrapping from scratch,
    /// which `wrap_stale_rows` relies on to keep a line's rows without wrapping it.
    fn update_lines<F>(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        new_text: &Rope,
        reuse_rows: bool,
        wrap_line: &mut F,
    ) where
        F: FnMut(&str, Pixels, usize) -> MeasuredWrap + ?Sized,
    {
        // Remove the old changed lines.
        let buffer_line_count = self.lines_count();
        let start_row = self.text.offset_to_point(range.start).row;
        let start_row = start_row.min(buffer_line_count.saturating_sub(1));
        let end_row = self.text.offset_to_point(range.end).row;
        let end_row = end_row.min(buffer_line_count.saturating_sub(1));

        // To add the new lines.
        let new_start_row = changed_text.offset_to_point(range.start).row;
        let new_end_row = changed_text
            .offset_to_point(range.start + new_text.len())
            .row;

        if self.wrap_width.is_none() {
            self.update_plain(
                changed_text,
                &[(start_row, end_row, new_start_row, new_end_row)],
            );
            return;
        }
        self.plain = None;

        let mut new_lines = Vec::with_capacity(new_end_row.saturating_sub(new_start_row) + 1);
        let wrap_width = self.wrap_width;
        let wrapping_indent = self.wrapping_indent;
        let generation = self.generation;
        let mut previous = self.lines.iter();
        debug_assert!(!reuse_rows || (new_start_row == 0 && range == &(0..self.text.len())));

        let mut lines = LinesFrom::new(changed_text, new_start_row);
        // line not contains `\n`.
        for _ in new_start_row..=new_end_row {
            let (line_start, line_str) = lines
                .next()
                .unwrap_or((changed_text.len(), Cow::Borrowed("")));
            if reuse_rows {
                if let Some(previous) = previous.next()
                    && wrap_width.is_some_and(|width| previous.valid_widths.contains(width))
                {
                    new_lines.push(LineItem {
                        generation,
                        ..previous.clone()
                    });
                    continue;
                }
            }
            new_lines.push(Self::wrap_line_item(
                wrap_width,
                wrapping_indent,
                &line_str,
                line_start,
                LineDirection::Unknown,
                generation,
                wrap_line,
            ));
        }

        drop(previous);
        if self.lines.is_empty() {
            self.lines = SumTree::from_iter(new_lines, &());
        } else {
            let mut cursor = self.lines.cursor::<BufferRows>(&());
            let mut new_tree = cursor.slice(&BufferRows(start_row), Bias::Right);
            // Skip the replaced rows
            cursor.seek_forward(&BufferRows(end_row + 1), Bias::Right);
            new_tree.extend(new_lines, &());
            // Untouched rows after the edit
            new_tree.append(cursor.suffix(), &());
            drop(cursor);
            self.lines = new_tree;
        }

        self.text = changed_text.clone();
        self.version = self.version.wrapping_add(1);
    }

    /// Replace the rows of sorted, disjoint `(old_start_row, old_end_row, new_start_row, new_end_row)`
    /// edits while the text is not wrapped. Only the row count and the longest line are kept, per
    /// block of rows; an edit rescans the blocks it touches.
    fn update_plain(&mut self, changed_text: &Rope, row_splices: &[(usize, usize, usize, usize)]) {
        self.lines = SumTree::new(&());
        self.plain = Some(match self.plain.take() {
            Some(old) => old
                .after_splices(changed_text, row_splices)
                .unwrap_or_else(|| PlainLines::scan(changed_text)),
            None => PlainLines::scan(changed_text),
        });
        self.text = changed_text.clone();
        self.version = self.version.wrapping_add(1);
    }

    /// Update the text wrapper and recalculate the wrapped lines.
    ///
    /// If the `text` is the same as the current text, do nothing.
    fn update_all(&mut self, text: &Rope, cx: &mut App) {
        self.update(text, &(0..text.len()), &text, cx);
    }

    /// Return display point (with soft wrap) from the given byte offset in the text.
    ///
    /// Panics if the `offset` is out of bounds.
    pub(crate) fn offset_to_display_point(&self, offset: usize) -> WrapDisplayPoint {
        self.offset_to_display_point_with_affinity(offset, false)
    }

    /// Like [`Self::offset_to_display_point`], but honours the caret's line-end affinity.
    ///
    /// A soft wrap boundary is one offset shared by two visual rows. Without affinity it always
    /// resolves to the start of the second row, which is wrong for a caret that is being drawn at
    /// the end of the first one -- vertical movement would then step from the row below the one
    /// the user can see.
    pub(crate) fn offset_to_display_point_with_affinity(
        &self,
        offset: usize,
        line_end_affinity: bool,
    ) -> WrapDisplayPoint {
        let row = self.text.offset_to_point(offset).row;
        let start = self.text.line_start_offset(row);
        if self.is_plain() {
            let rows = self.plain_rows();
            if row >= rows {
                return WrapDisplayPoint::new(rows, 0, 0);
            }
            let local_offset = offset.saturating_sub(start).min(self.text.line_len(row));
            return WrapDisplayPoint::new(row, 0, local_offset);
        }

        // Seek to buffer row
        let mut cursor = self.lines.cursor::<Dimensions<BufferRows, WrapRows>>(&());
        cursor.seek(&BufferRows(row), Bias::Right);
        let wrapped_row = cursor.start().1.0;
        let Some(line) = cursor.item() else {
            return WrapDisplayPoint::new(wrapped_row, 0, 0);
        };

        let local_offset = offset.saturating_sub(start);
        for (ix, range) in line.wrapped_lines.iter().enumerate() {
            // With affinity the boundary offset closes the current row instead of opening the
            // next one, so the range is matched inclusively.
            let matches =
                range.contains(&local_offset) || (line_end_affinity && local_offset == range.end);
            if matches {
                return WrapDisplayPoint::new(
                    wrapped_row + ix,
                    ix,
                    local_offset.saturating_sub(range.start),
                );
            }
        }

        // Otherwise return the eof of the line.
        let last_range = line.wrapped_lines.last().unwrap_or(&(0..0));
        let ix = line.lines_len().saturating_sub(1);
        return WrapDisplayPoint::new(wrapped_row + ix, ix, last_range.len());
    }

    /// Return byte offset in the text from the given display point (with soft wrap).
    ///
    /// Panics if the `point.row` is out of bounds.
    pub(crate) fn display_point_to_offset(&self, point: WrapDisplayPoint) -> usize {
        if self.is_plain() {
            if point.row >= self.plain_rows() {
                return self.text.len();
            }
            let line_start = self.text.line_start_offset(point.row);
            return line_start + point.column.min(self.text.line_len(point.row));
        }
        // Seek to wrap row `point.row`
        let mut cursor = self.lines.cursor::<Dimensions<WrapRows, BufferRows>>(&());
        cursor.seek(&WrapRows(point.row), Bias::Right);
        let Some(line) = cursor.item() else {
            return self.text.len();
        };
        let wrapped_row = cursor.start().0.0;
        let row = cursor.start().1.0;

        let line_start = self.text.line_start_offset(row);
        let local_row = point.row.saturating_sub(wrapped_row);
        if let Some(range) = line.wrapped_lines.get(local_row) {
            line_start + (range.start + point.column).min(range.end)
        } else {
            // If not found, return the end of the line.
            line_start + line.len()
        }
    }

    pub(crate) fn display_point_to_point(&self, point: WrapDisplayPoint) -> TreeSitterPoint {
        let offset = self.display_point_to_offset(point);
        self.text.offset_to_point(offset)
    }

    pub(crate) fn point_to_display_point(&self, point: TreeSitterPoint) -> WrapDisplayPoint {
        let offset = self.text.point_to_offset(point);
        self.offset_to_display_point(offset)
    }
}

/// Lines of a rope from a row on, with their start offsets and without their `\n`.
///
/// Walks the rope's chunks once, where looking up every line from the root would descend the
/// tree twice per line. A line within one chunk is borrowed.
struct LinesFrom<'a> {
    chunks: ropey::iter::Chunks<'a>,
    /// Unread text of the current chunk.
    rest: &'a str,
    /// Start of a line continued from earlier chunks.
    pending: Option<String>,
    offset: usize,
    done: bool,
}

impl<'a> LinesFrom<'a> {
    fn new(text: &'a Rope, row: usize) -> Self {
        let offset = text.line_start_offset(row);
        let (mut chunks, chunk_start) = text.chunks_at(offset);
        let rest = chunks
            .next()
            .map_or("", |chunk| &chunk[offset - chunk_start..]);
        Self {
            chunks,
            rest,
            pending: None,
            offset,
            done: false,
        }
    }
}

impl<'a> Iterator for LinesFrom<'a> {
    type Item = (usize, Cow<'a, str>);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(newline) = self.rest.find('\n') {
                let piece = &self.rest[..newline];
                self.rest = &self.rest[newline + 1..];
                return Some(self.line(piece));
            }
            match self.chunks.next() {
                Some(chunk) => {
                    if !self.rest.is_empty() {
                        self.pending
                            .get_or_insert_with(String::new)
                            .push_str(self.rest);
                    }
                    self.rest = chunk;
                }
                // The text after the last `\n` is a line too, even when empty.
                None if !self.done => {
                    self.done = true;
                    let piece = std::mem::take(&mut self.rest);
                    return Some(self.line(piece));
                }
                None => return None,
            }
        }
    }
}

impl<'a> LinesFrom<'a> {
    fn line(&mut self, piece: &'a str) -> (usize, Cow<'a, str>) {
        let line = match self.pending.take() {
            Some(mut pending) => {
                pending.push_str(piece);
                Cow::Owned(pending)
            }
            None => Cow::Borrowed(piece),
        };
        let start = self.offset;
        self.offset += line.len() + 1;
        (start, line)
    }
}

/// Byte lengths of the lines from a row on, without their `\n`, read from the rope chunks without
/// copying a line that spans chunks. The text after the last `\n` is a line too, even when empty.
struct LineLens<'a> {
    chunks: ropey::iter::Chunks<'a>,
    /// Unread text of the current chunk.
    rest: &'a str,
    done: bool,
}

impl<'a> LineLens<'a> {
    fn new(text: &'a Rope, row: usize) -> Self {
        let offset = text.line_start_offset(row);
        let (mut chunks, chunk_start) = text.chunks_at(offset);
        let rest = chunks
            .next()
            .map_or("", |chunk| &chunk[offset - chunk_start..]);
        Self {
            chunks,
            rest,
            done: false,
        }
    }
}

impl Iterator for LineLens<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.done {
            return None;
        }
        let mut len = 0;
        loop {
            if let Some(newline) = self.rest.find('\n') {
                self.rest = &self.rest[newline + 1..];
                return Some(len + newline);
            }
            len += self.rest.len();
            match self.chunks.next() {
                Some(chunk) => self.rest = chunk,
                None => {
                    self.done = true;
                    self.rest = "";
                    return Some(len);
                }
            }
        }
    }
}

/// A display point within the soft-wrapped text.
///
/// This represents a position in the text after soft-wrapping,
/// with an additional `local_row` field tracking the wrap line
/// within the original buffer line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WrapDisplayPoint {
    /// The 0-based soft wrapped row index in the text.
    pub row: usize,
    /// The 0-based row index in local line (include first line).
    ///
    /// This value only valid when return from [`TextWrapper::offset_to_display_point`], otherwise it will be ignored.
    pub local_row: usize,
    /// The 0-based column byte index in the display line (with soft wrap).
    pub column: usize,
}

impl WrapDisplayPoint {
    pub(crate) fn new(row: usize, local_row: usize, column: usize) -> Self {
        Self {
            row,
            local_row,
            column,
        }
    }
}

/// The layout info of a line with soft wrapped lines.
pub(crate) struct LineLayout {
    /// Total bytes length of this line.
    len: usize,
    /// The soft wrapped lines of this line (Include the first line).
    pub(crate) wrapped_lines: SmallVec<[InputLine; 1]>,
    /// Extra left offset applied to continuation wrapped lines, used to reserve the first line's
    /// indentation when [`WrappingIndent::Same`] is used.
    pub(crate) wrap_indent: Pixels,
    pub(crate) longest_width: Pixels,
    /// The edge this line's rows are aligned to.
    pub(crate) align: TextAlign,
    /// Whether this is the placeholder of an empty input. The caret then stands
    /// where a row without text starts.
    pub(crate) is_placeholder: bool,
    pub(crate) whitespace_indicators: Option<WhitespaceIndicators>,
    /// Whitespace indicators: (line_index, x_position, the tab's width, or `None` for a space)
    pub(crate) whitespace_chars: Vec<(usize, Pixels, Option<Pixels>)>,
    /// Whether any run of this line carries a background color, so [`Self::paint_background`]
    /// can skip the glyph walk for the common case of a line without highlights.
    has_background: bool,
}

impl LineLayout {
    pub(crate) fn new() -> Self {
        Self {
            len: 0,
            longest_width: px(0.),
            align: TextAlign::Left,
            is_placeholder: false,
            wrapped_lines: SmallVec::new(),
            wrap_indent: px(0.),
            whitespace_chars: Vec::new(),
            whitespace_indicators: None,
            has_background: false,
        }
    }

    /// Record whether any run of this line carries a background color.
    pub(crate) fn with_background(mut self, has_background: bool) -> Self {
        self.has_background = has_background;
        self
    }

    /// Set the left offset reserved for continuation wrapped lines.
    pub(crate) fn wrap_indent(mut self, wrap_indent: Pixels) -> Self {
        self.wrap_indent = wrap_indent;
        self
    }

    /// The pixel indent applied to the given visual line, relative to the line's
    /// leading text. Only continuation lines (index > 0) are indented.
    #[inline]
    fn line_indent(&self, line_index: usize) -> Pixels {
        if line_index == 0 {
            px(0.)
        } else {
            self.wrap_indent
        }
    }

    /// The edge a paragraph starts at: the right for one whose first strong
    /// character reads right to left (UAX #9, P2 and P3), else the left.
    pub(crate) fn start_align(&self) -> TextAlign {
        let direction = self
            .wrapped_lines
            .iter()
            .map(|row| unicode_bidi::get_base_direction(row.text.as_ref()))
            .find(|direction| *direction != unicode_bidi::Direction::Mixed);
        if direction == Some(unicode_bidi::Direction::Rtl) {
            TextAlign::Right
        } else {
            TextAlign::Left
        }
    }

    /// Where the given visual line starts, from the left of a text area
    /// `content_width` wide: its indent and its alignment.
    ///
    /// Each visual line is aligned on its own, by its own width, as it is
    /// painted, so the caret, a selection and a click land where it is drawn.
    pub(crate) fn row_x(&self, line_index: usize, content_width: Pixels) -> Pixels {
        let width = self
            .wrapped_lines
            .get(line_index)
            .map_or(px(0.), |line| line.width);
        self.line_indent(line_index) + self.aligned_x(width, content_width)
    }

    /// Where a row of this `width` starts in `content_width`, by its alignment.
    fn aligned_x(&self, width: Pixels, content_width: Pixels) -> Pixels {
        match self.align {
            TextAlign::Left => px(0.),
            TextAlign::Center => (content_width - width).half().max(px(0.)),
            TextAlign::Right => (content_width - width).max(px(0.)),
        }
    }

    pub(crate) fn lines(mut self, wrapped_lines: SmallVec<[ShapedLine; 1]>) -> Self {
        self.set_wrapped_lines(wrapped_lines);
        self
    }

    pub(crate) fn set_wrapped_lines(&mut self, wrapped_lines: SmallVec<[ShapedLine; 1]>) {
        self.len = wrapped_lines.iter().map(|l| l.len).sum();
        let width = wrapped_lines
            .iter()
            .map(|l| l.width)
            .max()
            .unwrap_or_default();
        self.longest_width = width;
        self.wrapped_lines = wrapped_lines.into_iter().map(InputLine::from).collect();
    }

    pub(crate) fn inline_lines(mut self, lines: SmallVec<[InputLine; 1]>) -> Self {
        self.len = lines.iter().map(|line| line.len).sum();
        self.longest_width = lines
            .iter()
            .map(|line| line.width)
            .max()
            .unwrap_or_default();
        self.wrapped_lines = lines;
        self
    }

    pub(crate) fn with_whitespaces(mut self, indicators: Option<WhitespaceIndicators>) -> Self {
        self.whitespace_indicators = indicators;
        let Some(indicators) = self.whitespace_indicators.as_ref() else {
            return self;
        };

        let space_indicator_offset = indicators.space.width.half();

        for (line_index, wrapped_line) in self.wrapped_lines.iter().enumerate() {
            // A windowed long line only indicates whitespace it painted.
            let ranges = if wrapped_line.is_windowed() {
                wrapped_line.shaped_ranges()
            } else {
                vec![0..wrapped_line.text.len()]
            };
            let chars = ranges.into_iter().flat_map(|range| {
                wrapped_line.text[range.clone()]
                    .char_indices()
                    .map(move |(ix, c)| (range.start + ix, c))
            });
            for (relative_offset, c) in chars {
                if matches!(c, ' ' | '\t') {
                    let is_tab = c == '\t';
                    let (start_x, end_x) = wrapped_line
                        .x_range_for_chars(relative_offset..relative_offset + c.len_utf8());
                    // Center the indicator in the actual character's space
                    let x_position = if c == ' ' {
                        (start_x + end_x).half() - space_indicator_offset
                    } else {
                        start_x
                    };

                    self.whitespace_chars.push((
                        line_index,
                        x_position,
                        is_tab.then_some(end_x - start_x),
                    ));
                }
            }
        }
        self
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Get the position (x, y) for the given index in this line layout.
    ///
    /// - The `offset` is a local byte index in this line layout.
    /// - When `line_end_affinity` is true, an offset at a soft wrap boundary is placed at
    ///   the end of the current visual line rather than the start of the next one.
    /// - The return value is relative to the top-left corner of this line layout, start from (0, 0)
    pub(crate) fn position_for_index(
        &self,
        offset: usize,
        last_layout: &LastLayout,
        line_end_affinity: bool,
    ) -> Option<Point<Pixels>> {
        let mut acc_len = 0;
        let mut offset_y = px(0.);

        for (i, line) in self.wrapped_lines.iter().enumerate() {
            let is_last = i + 1 == self.wrapped_lines.len();

            let matches = if line.len == 0 {
                // Empty visual lines still own their boundary offset.
                offset == acc_len
            } else if is_last || line_end_affinity {
                // Inclusive: cursor can sit at end of this visual line.
                offset >= acc_len && offset <= acc_len + line.len
            } else {
                // Exclusive: boundary offset belongs to the next visual line.
                offset >= acc_len && offset < acc_len + line.len
            };

            if matches {
                let content_width = last_layout.content_width;
                let x = if self.is_placeholder {
                    self.aligned_x(px(0.), content_width)
                } else {
                    line.x_for_index(offset.saturating_sub(acc_len)) + self.row_x(i, content_width)
                };
                return Some(point(x, offset_y));
            }

            // Always advance by actual line length. The last line gets +1 so the
            // cursor can be placed after the final character.
            acc_len += if is_last { line.len + 1 } else { line.len };
            offset_y += last_layout.line_height;
        }

        None
    }

    /// Get the closest index for the given x in this line layout.
    ///
    /// This ignores y, so it only makes sense for a layout that is known to occupy a single
    /// visual line. Wrapped layouts must use [`Self::closest_index_for_position`], which also
    /// reports the caret affinity that a wrap boundary needs.
    pub(crate) fn closest_index_for_x(&self, x: Pixels, last_layout: &LastLayout) -> usize {
        let mut acc_len = 0;

        for (i, line) in self.wrapped_lines.iter().enumerate() {
            let x = x - self.row_x(i, last_layout.content_width);
            if x <= line.width {
                return acc_len + line.closest_index_for_x(x);
            }
            acc_len += line.len;
        }

        acc_len
    }

    /// Resolve `pos` to the wrapped sub-line under it.
    ///
    /// Returns the sub-line index, the byte offset that sub-line starts at within this line
    /// layout, and `pos.x` translated into that sub-line's own coordinate space.
    fn wrapped_line_at(
        &self,
        pos: Point<Pixels>,
        last_layout: &LastLayout,
    ) -> Option<(usize, usize, Pixels)> {
        let mut offset = 0;
        let mut line_top = px(0.);

        for (i, line) in self.wrapped_lines.iter().enumerate() {
            let line_bottom = line_top + last_layout.line_height;
            if pos.y >= line_top && pos.y < line_bottom {
                return Some((i, offset, pos.x - self.row_x(i, last_layout.content_width)));
            }

            offset += line.len;
            line_top = line_bottom;
        }

        None
    }

    /// Get the index for the given position (x, y) in this line layout.
    ///
    /// The `pos` is relative to the top-left corner of this line layout, start from (0, 0).
    ///
    /// Returns a local byte index in this line layout (start from 0) together with the caret
    /// affinity to use for it: `true` when the index landed on the wrap boundary of a non-final
    /// sub-line. That boundary offset is shared by the end of one visual line and the start of
    /// the next, so the affinity is what tells [`Self::position_for_index`] which of the two the
    /// caret belongs to. Without it a click past the last glyph of a wrapped line would put a
    /// visible caret on the following line.
    pub(crate) fn closest_index_for_position(
        &self,
        pos: Point<Pixels>,
        last_layout: &LastLayout,
    ) -> Option<(usize, bool)> {
        let (i, offset, x) = self.wrapped_line_at(pos, last_layout)?;
        let line = &self.wrapped_lines[i];
        let ix = line.closest_index_for_x(x);
        let line_end_affinity = i + 1 < self.wrapped_lines.len() && ix == line.len;

        Some((offset + ix, line_end_affinity))
    }

    /// How many columns the given position sits past the end of the line under it.
    ///
    /// Past the end of a line there is no glyph to hit-test against, so a position out
    /// there resolves to the line end and loses how far right it really was. The extra
    /// distance is reported here in whole spaces, letting a columnar selection keep its
    /// width over a short row. Only the final visual line of a wrapped layout has that
    /// trailing space; a continuation line ends at a wrap boundary, where the next glyph
    /// merely lives on the following row.
    ///
    /// The `pos` is relative to the top-left corner of this line layout, start from (0, 0).
    pub(crate) fn columns_past_line_end(
        &self,
        pos: Point<Pixels>,
        last_layout: &LastLayout,
    ) -> usize {
        let Some((i, _, x)) = self.wrapped_line_at(pos, last_layout) else {
            return 0;
        };

        if i + 1 < self.wrapped_lines.len() || last_layout.space_width <= px(0.) {
            return 0;
        }

        let past_end = x - self.wrapped_lines[i].width;
        if past_end <= px(0.) {
            return 0;
        }

        (past_end / last_layout.space_width).round() as usize
    }

    pub(crate) fn index_for_position(
        &self,
        pos: Point<Pixels>,
        last_layout: &LastLayout,
    ) -> Option<usize> {
        let (i, offset, x) = self.wrapped_line_at(pos, last_layout)?;

        Some(offset + self.wrapped_lines[i].index_for_x(x)?)
    }

    pub(crate) fn size(&self, line_height: Pixels) -> Size<Pixels> {
        let width = self
            .wrapped_lines
            .iter()
            .enumerate()
            .map(|(ix, line)| line.width + self.line_indent(ix))
            .max()
            .unwrap_or(self.longest_width);
        size(width, self.wrapped_lines.len() * line_height)
    }

    /// Paint only the glyph background quads of this line.
    ///
    /// gpui's [`ShapedLine::paint`] does not draw backgrounds, so every line painted with
    /// [`Self::paint`] needs this called first, with the same origin and content width.
    pub(crate) fn paint_background(
        &self,
        pos: Point<Pixels>,
        line_height: Pixels,
        content_width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Painting a background walks every glyph and pushes a scene layer, so skip the
        // whole pass for lines that have no background color to paint.
        if !self.has_background {
            return;
        }

        for (ix, line) in self.wrapped_lines.iter().enumerate() {
            _ = line.paint_background(
                pos + point(self.row_x(ix, content_width), ix * line_height),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    pub(crate) fn paint(
        &self,
        pos: Point<Pixels>,
        line_height: Pixels,
        content_width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        for (ix, line) in self.wrapped_lines.iter().enumerate() {
            _ = line.paint(
                pos + point(self.row_x(ix, content_width), ix * line_height),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }

        // Paint whitespace indicators
        if let Some(indicators) = self.whitespace_indicators.as_ref() {
            for (line_index, x_position, tab_width) in &self.whitespace_chars {
                let origin = point(
                    pos.x + *x_position + self.row_x(*line_index, content_width),
                    pos.y + *line_index as f32 * line_height,
                );

                match tab_width {
                    Some(tab_width) => {
                        let tab_cell = ContentMask {
                            bounds: Bounds::new(origin, size(*tab_width, line_height)),
                        };
                        window.with_content_mask(Some(tab_cell), |window| {
                            _ = indicators.tab.paint(
                                origin,
                                line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        });
                    }
                    None => {
                        _ = indicators.space.paint(
                            origin,
                            line_height,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[cfg(target_os = "linux")]
    use gpui::TestAppContext;
    use gpui::{Boundary, FontFeatures, FontStyle, FontWeight, px};

    #[cfg(target_os = "linux")]
    fn shaped_width(text: &str, font: &Font, font_size: Pixels, cx: &App) -> Pixels {
        gpui::WindowTextSystem::new(cx.text_system().clone())
            .layout_line(
                text,
                font_size,
                &[gpui::TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: gpui::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
            .width
    }

    // Linux exposes its native text engine without creating a desktop window.
    // macOS platform creation requires the main thread, and Windows headless
    // mode uses NoopTextSystem rather than native shaping.
    #[cfg(target_os = "linux")]
    fn shaping_test_context() -> TestAppContext {
        let platform = gpui_platform::current_platform(true);
        TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            platform.text_system(),
        )
    }

    #[test]
    fn no_right_to_left_character_is_overlooked() {
        for c in '\0'..=char::MAX {
            let text = format!("1{c}");
            let is_rtl = get_base_direction(text.as_str()) == Direction::Rtl;
            assert!(!is_rtl || can_have_rtl(&text), "{c:?}");
        }
        // The shortcut for ASCII gives the same answer as reading every character.
        for c in ('\0'..='\u{FF}').chain(['غ', '١', '\u{200F}', '\u{2067}', '€', '合']) {
            for text in [format!("{c} غ"), format!("1 {c}غ"), format!("€{c} غ a")] {
                let is_rtl = get_base_direction(text.as_str()) == Direction::Rtl;
                assert_eq!(starts_right_to_left(&text), is_rtl, "{text:?}");
            }
        }
        assert!(!can_have_rtl("12 345,67 € – 890,12 € 合计，ไทย हिन्दी 🙂"));
        // At every place around the edge of a chunk.
        for len in 60..70 {
            assert!(can_have_rtl(&format!("{}غ", "1".repeat(len))));
            assert!(can_have_rtl(&format!("{}\u{200F}", "1".repeat(len))));
        }
    }

    #[test]
    #[cfg(any(not(windows), feature = "gpui-fast"))]
    fn a_direction_kept_from_another_width_is_the_one_read_again() {
        for (line, turned) in [
            ("مرحبا Studio Eight غدا.", true),
            ("Studio Eight مرحبا غدا.", true),
            ("مرحبا بكم غدا صباحا.", false),
            ("12 345,67 € 890,12 € 合计", false),
            ("one two three four", false),
        ] {
            let spaces: Vec<usize> = line.match_indices(' ').map(|(ix, _)| ix + 1).collect();
            let two_rows = |at: usize| [0..at, at..line.len()];
            let whole = 0..line.len();

            let mut kept = LineDirection::Unknown;
            let mut any_turned = false;
            for &at in &spaces {
                let read_again = LineDirection::new(line, &two_rows(at), LineDirection::Unknown);
                kept = LineDirection::new(line, &two_rows(at), kept);
                assert_eq!(kept, read_again, "{line} at {at}");
                any_turned |= matches!(kept, LineDirection::Paragraph { turned: true, .. });

                // Back in one row, the line is a paragraph of its own.
                kept = LineDirection::new(line, std::slice::from_ref(&whole), kept);
                assert!(!matches!(
                    kept,
                    LineDirection::Paragraph { turned: true, .. }
                ));
            }
            assert_eq!(any_turned, turned, "{line}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn production_wrap_keeps_shaped_cjk_latin_boundary_during_edits() {
        let cx = shaping_test_context();
        cx.update(|cx| {
            let font = test_font();
            let font_size = px(14.);
            let prefix = "abcd的";
            let width = shaped_width(prefix, &font, font_size, cx);
            assert!(shaped_width("abcd的s", &font, font_size, cx) > width);
            let mut wrapper = TextWrapper::new(font.clone(), font_size, Some(width));
            let mut previous = Rope::new();

            for value in ["abcd的", "abcd的s", "abcd的ss", "abcd的s", "abcd的"] {
                let text = Rope::from(value);
                let start = previous.len().min(text.len());
                let inserted = Rope::from(text.slice(start..).to_string());
                wrapper.update(&text, &(start..previous.len()), &inserted, cx);
                let expected = if value.ends_with('s') {
                    vec![0..prefix.len(), prefix.len()..value.len()]
                } else {
                    vec![0..prefix.len()]
                };
                assert_eq!(wrapper.line(0).unwrap().wrapped_lines.as_slice(), expected);
                for range in &wrapper.line(0).unwrap().wrapped_lines {
                    assert!(shaped_width(&value[range.clone()], &font, font_size, cx) <= width);
                }
                assert_eq!(
                    wrapper.offset_to_display_point(value.len()).row,
                    usize::from(value.ends_with('s'))
                );
                previous = text;
            }
        });
    }

    /// Text drawn in another weight or style is measured in it at the new font size too, for the
    /// lines on screen as for those wrapped later, and through a second change midway.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_font_wraps_font_spans_as_drawn() {
        let cx = shaping_test_context();
        cx.update(|cx| {
            let line = "some words drawn in another weight, enough of them to wrap 中文";
            let text = Rope::from(vec![line; 60].join("\n"));
            let spans: Rc<[FontSpan]> = (0..60)
                .filter(|row| row % 3 != 0)
                .map(|row| {
                    let start = text.line_start_offset(row);
                    FontSpan {
                        range: start + 5..start + 40,
                        weight: (row % 3 == 1).then_some(FontWeight::BOLD),
                        style: (row % 3 == 2).then_some(FontStyle::Italic),
                    }
                })
                .collect();
            let mut font = test_font();
            font.family = "Liberation Sans".into();
            let rows = |wrapper: &TextWrapper| {
                wrapper
                    .iter_lines()
                    .map(|line| line.wrapped_lines.to_vec())
                    .collect::<Vec<_>>()
            };
            let mut wrapper = TextWrapper::new(font.clone(), px(14.), Some(px(200.)));
            wrapper.prepare_if_need(&text, cx);
            wrapper.set_font_spans(spans.clone(), cx);

            for size in [15., 17., 13.] {
                let mut full = TextWrapper::new(font.clone(), px(size), Some(px(200.)));
                full.set_font_spans(spans.clone(), cx);
                full.prepare_if_need(&text, cx);

                wrapper.begin_font(font.clone(), px(size), cx);
                wrapper.wrap_stale_rows(20..30, None, cx);
                assert_eq!(rows(&wrapper)[20..30], rows(&full)[20..30], "{size} px");
                assert!(wrapper.has_stale_rows());
                if size == 15. {
                    // The next font comes while the other lines still wait.
                    continue;
                }
                wrapper.wrap_stale_rows(0..60, None, cx);
                assert_eq!(rows(&wrapper), rows(&full), "{size} px");
            }
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn production_wrap_preserves_words_and_complete_graphemes() {
        let cx = shaping_test_context();
        cx.update(|cx| {
            let font = test_font();
            let font_size = px(14.);
            for (value, prefix) in [("hello world", "hello "), ("a👩‍💻b", "a👩‍💻")] {
                // Either complete row must fit even when the native font makes
                // the second word wider than the first word and its space.
                let width = shaped_width(prefix, &font, font_size, cx).max(shaped_width(
                    &value[prefix.len()..],
                    &font,
                    font_size,
                    cx,
                ));
                assert!(shaped_width(value, &font, font_size, cx) > width);
                let text = Rope::from(value);
                let mut wrapper = TextWrapper::new(font.clone(), font_size, Some(width));
                wrapper.update(&text, &(0..0), &text, cx);
                assert_eq!(
                    wrapper.line(0).unwrap().wrapped_lines.as_slice(),
                    [0..prefix.len(), prefix.len()..value.len()]
                );
                for range in &wrapper.line(0).unwrap().wrapped_lines {
                    assert!(shaped_width(&value[range.clone()], &font, font_size, cx) <= width);
                }
            }
        });
    }

    #[test]
    fn measured_wrap_keeps_cjk_latin_boundary_stable_during_edits() {
        let measure = |text: &str| {
            px(text
                .chars()
                .map(|c| if c.is_ascii() { 1. } else { 2. })
                .sum())
        };
        let mut wrapper = TextWrapper::new(gpui::font("Arial"), px(14.), Some(px(6.)));
        let mut previous = Rope::new();
        for value in ["abcd的", "abcd的s", "abcd的ss", "abcd的s", "abcd的"] {
            let text = Rope::from(value);
            let start = previous.len().min(text.len());
            let inserted = Rope::from(text.slice(start..).to_string());
            wrapper._update(
                &text,
                &(start..previous.len()),
                &inserted,
                &mut |line, width, _| {
                    measured_wrap_boundaries(line, width, WrappingIndent::None, measure)
                },
            );
            let expected = if value.ends_with('s') {
                vec![0..7, 7..value.len()]
            } else {
                vec![0..7]
            };
            assert_eq!(wrapper.line(0).unwrap().wrapped_lines.as_slice(), expected);
            let cursor = wrapper.offset_to_display_point(value.len());
            assert_eq!(cursor.row, usize::from(value.ends_with('s')));
            previous = text;
        }
    }

    #[test]
    fn measured_wrap_preserves_words_graphemes_and_indentation() {
        let wrap = |text: &str, width, indent| {
            measured_wrap_boundaries(text, px(width), indent, |s| {
                px(s.graphemes(true).count() as f32)
            })
            .into_iter()
            .map(|b| b.ix)
            .collect::<Vec<_>>()
        };
        assert_eq!(wrap("hello world", 8., WrappingIndent::None), vec![6]);
        assert_eq!(wrap("a👩‍💻b", 2., WrappingIndent::None), vec!["a👩‍💻".len()]);
        assert_eq!(wrap("  abcdefgh", 5., WrappingIndent::Same), vec![5, 8]);
        assert_eq!(wrap("  abcdefgh", 5., WrappingIndent::None), vec![2, 7]);
        assert!(wrap("", 0., WrappingIndent::None).is_empty());
        assert_eq!(wrap("abc", 0., WrappingIndent::None), vec![1, 2]);
        // Closing punctuation stays with the preceding Chinese character.
        assert_eq!(wrap("你好，世界", 2., WrappingIndent::None), vec![3, 9]);
    }

    #[test]
    fn rope_lines_walk_matches_line_lookups() {
        let long = "x".repeat(5000);
        let texts = [
            String::new(),
            "\n".into(),
            "a\n\nb".into(),
            "Hello, 世界!\r\nsecond\nthird\n".into(),
            format!("{long}\n{long}é{long}\n\n中{long}"),
            format!("{long}\n").repeat(40),
        ];
        for text in texts {
            let rope = Rope::from(text.as_str());
            for row in 0..rope.lines_len() {
                let walked: Vec<(usize, String)> = LinesFrom::new(&rope, row)
                    .map(|(start, line)| (start, line.into_owned()))
                    .collect();
                let looked_up: Vec<(usize, String)> = (row..rope.lines_len())
                    .map(|row| {
                        (
                            rope.line_start_offset(row),
                            rope.slice_line(row).to_string(),
                        )
                    })
                    .collect();
                assert_eq!(walked, looked_up, "{text:?} from row {row}");
            }
        }
    }

    #[test]
    fn test_update() {
        let font = gpui::Font {
            family: "Arial".into(),
            weight: FontWeight::default(),
            style: FontStyle::Normal,
            features: FontFeatures::default(),
            fallbacks: None,
        };

        let mut wrapper = TextWrapper::new(font, px(14.), None);
        let mut text = Rope::from(
            "Hello, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。",
        );

        fn fake_wrap_line(_line: &str, _wrap_width: Pixels, _: usize) -> Vec<Boundary> {
            vec![]
        }

        #[track_caller]
        fn assert_wrapper_lines(text: &Rope, wrapper: &TextWrapper, expected_lines: &[&[&str]]) {
            let mut actual_lines = vec![];
            let mut offset = 0;
            for line in wrapper.iter_lines() {
                actual_lines.push(
                    line.wrapped_lines
                        .iter()
                        .map(|range| text.slice(offset + range.start..offset + range.end))
                        .collect::<Vec<_>>(),
                );
                // +1 \n
                offset += line.len() + 1;
            }
            assert_eq!(actual_lines, expected_lines);
        }

        wrapper._update(&text, &(0..text.len()), &text, &mut fake_wrap_line);
        assert_eq!(wrapper.lines_count(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["Hello, 世界!\r"],
                &["This is second line."],
                &["This is third line."],
                &["这里是第 4 行。"],
            ],
        );

        // Add a new text to end
        let range = text.len()..text.len();
        let new_text = "New text";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "Hello, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines_count(), 4);
        assert_eq!(wrapper.lines_count(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["Hello, 世界!\r"],
                &["This is second line."],
                &["This is third line."],
                &["这里是第 4 行。New text"],
            ],
        );

        // Replace first line `Hello` to `AAA`
        let range = 0..5;
        let new_text = "AAA";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "AAA, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines_count(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["AAA, 世界!\r"],
                &["This is second line."],
                &["This is third line."],
                &["这里是第 4 行。New text"],
            ],
        );

        // Remove the second line
        let start_offset = text.line_start_offset(1);
        let end_offset = text.line_end_offset(1);
        let range = start_offset..end_offset + 1;
        text.replace(range.clone(), "");
        wrapper._update(&text, &range, &Rope::from(""), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "AAA, 世界!\r\nThis is third line.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines_count(), 3);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["AAA, 世界!\r"],
                &["This is third line."],
                &["这里是第 4 行。New text"],
            ],
        );

        // Replace the first 2 lines to "This is a new line."
        let range = text.line_start_offset(0)..text.line_end_offset(1) + 1;
        let new_text = "This is a new line.\nThis is new line 2.\n";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a new line.\nThis is new line 2.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines_count(), 3);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["This is a new line."],
                &["This is new line 2."],
                &["这里是第 4 行。New text"],
            ],
        );

        // Add a new line at the end
        let range = text.len()..text.len();
        let new_text = "\nThis is a new line at the end.";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a new line.\nThis is new line 2.\n这里是第 4 行。New text\nThis is a new line at the end."
        );
        assert_eq!(wrapper.lines_count(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["This is a new line."],
                &["This is new line 2."],
                &["这里是第 4 行。New text"],
                &["This is a new line at the end."],
            ],
        );

        // Add a new line at the beginning
        let range = 0..0;
        let new_text = "This is a new line at the beginning.\n";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a new line at the beginning.\nThis is a new line.\nThis is new line 2.\n这里是第 4 行。New text\nThis is a new line at the end."
        );
        assert_eq!(wrapper.lines_count(), 5);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["This is a new line at the beginning."],
                &["This is a new line."],
                &["This is new line 2."],
                &["这里是第 4 行。New text"],
                &["This is a new line at the end."],
            ],
        );

        // Remove all to at least one line in `lines`.
        let range = 0..text.len();
        let new_text = "";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut fake_wrap_line);
        assert_eq!(text.to_string(), "");
        assert_eq!(wrapper.lines_count(), 1);
        assert_eq!(wrapper.line(0).unwrap().wrapped_lines.as_slice(), [0..0]);

        // Test update_all
        let range = 0..text.len();
        let new_text = "This is a full text.\nThis is a second line.";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &text, &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a full text.\nThis is a second line."
        );
        assert_eq!(wrapper.lines_count(), 2);
    }

    fn test_font() -> gpui::Font {
        gpui::Font {
            family: "Arial".into(),
            weight: FontWeight::default(),
            style: FontStyle::Normal,
            features: FontFeatures::default(),
            fallbacks: None,
        }
    }

    /// Font spans move over edits by the same rule as the decorations they come from.
    #[test]
    fn font_spans_follow_edits_like_decorations() {
        let bold = |range: Range<usize>| FontSpan {
            range,
            weight: Some(FontWeight::BOLD),
            style: None,
        };
        let mut wrapper = TextWrapper::new(test_font(), px(14.), Some(px(100.)));
        wrapper.font_spans = Rc::from([bold(2..6), bold(10..12)]);
        // Typing at a span's edge leaves it as it is; typing inside widens it.
        wrapper.adjust_font_spans(&(2..2), 3);
        wrapper.adjust_font_spans(&(8..8), 1);
        assert_eq!(&*wrapper.font_spans, &[bold(5..10), bold(14..16)]);
        // A span whose text is deleted is dropped; one deleted in part shrinks.
        wrapper.adjust_font_spans(&(4..15), 0);
        assert_eq!(&*wrapper.font_spans, &[bold(4..5)]);
    }

    /// Without wrapping no `LineItem` is kept, and the rows answered from the rope match the text
    /// through edits that insert, delete and reshape lines around the longest one.
    #[test]
    fn unwrapped_rows_follow_edits_without_line_items() {
        fn check(wrapper: &TextWrapper, text: &Rope) {
            assert!(wrapper.lines.is_empty(), "no line items while not wrapped");
            let lines: Vec<String> = text.to_string().split('\n').map(str::to_string).collect();
            assert_eq!(wrapper.lines_count(), lines.len());
            assert_eq!(wrapper.len(), lines.len());
            let longest = lines.iter().map(String::len).max().unwrap_or(0);
            let longest_row = lines.iter().position(|line| line.len() == longest).unwrap();
            assert_eq!(wrapper.longest_row(), longest_row, "{:?}", text.to_string());
            for (row, line) in lines.iter().enumerate() {
                let item = wrapper.line(row).expect("line");
                assert_eq!(item.len(), line.len());
                assert_eq!(item.wrapped_lines.as_slice(), &[0..line.len()]);
                assert_eq!(wrapper.buffer_line_to_wrap_row_range(row), row..row + 1);
                assert_eq!(wrapper.wrap_row_to_buffer_line(row), row);
                let start = text.line_start_offset(row);
                let point = wrapper.offset_to_display_point(start + line.len());
                assert_eq!((point.row, point.column), (row, line.len()));
                assert_eq!(wrapper.display_point_to_offset(point), start + line.len());
            }
            assert!(wrapper.line(lines.len()).is_none());
        }

        let mut wrapper = TextWrapper::new(test_font(), px(14.), None);
        let mut text = Rope::from("a\nbb\nthe longest\nccc\n");
        wrapper._update(&text, &(0..text.len()), &text, &mut |_, _, _| vec![]);
        check(&wrapper, &text);

        // (range in the current text, replacement)
        let edits: &[(Range<usize>, &str)] = &[
            (0..0, "new first\nline\n"), // rows before the longest shift it down
            (0..1, ""),                  // a row before it changes
            (16..16, "x\ny\nz\n"),       // more rows before it
            (30..30, "this one is longer still"), // a later row becomes the longest
            (2..20, ""),                 // delete across rows, touching the longest
            (0..0, "tie!"),              // a tie keeps the first row
        ];
        for (range, new_text) in edits {
            let range = range.start.min(text.len())..range.end.min(text.len());
            text.replace(range.clone(), new_text);
            wrapper._update(&text, &range, &Rope::from(*new_text), &mut |_, _, _| vec![]);
            check(&wrapper, &text);
        }

        let all = 0..text.len();
        text.replace(all.clone(), "");
        wrapper._update(&text, &all, &Rope::new(), &mut |_, _, _| vec![]);
        check(&wrapper, &text);
    }
    /// Across many blocks, rescanning only the touched blocks gives what a scan of the whole text
    /// gives, through edits that shrink, grow, split and join lines, the longest one included.
    #[test]
    fn unwrapped_blocks_match_a_full_scan() {
        let lines: Vec<String> = (0..5000).map(|i| "x".repeat((i * 7919) % 97)).collect();
        let mut text = Rope::from(lines.join("\n").as_str());
        let mut wrapper = TextWrapper::new(test_font(), px(14.), None);
        wrapper._update(&text, &(0..text.len()), &text, &mut |_, _, _| vec![]);
        assert!(wrapper.plain.as_ref().unwrap().blocks.len() > 4);

        let mut seed: u64 = 7;
        let mut next = |bound: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % bound.max(1)
        };
        for step in 0..400 {
            let (range, new_text) = match step % 4 {
                // Shrink the longest line, so another one has to be found.
                0 => {
                    let row = wrapper.longest_row();
                    let end = text.line_end_offset(row);
                    let start = text.line_start_offset(row).max(end.saturating_sub(5));
                    (start..end, String::new())
                }
                // Grow a line.
                1 => {
                    let at = text.line_end_offset(next(text.lines_len()));
                    (at..at, "y".repeat(next(150)))
                }
                // Split lines, sometimes many at once.
                2 => {
                    let at = text.line_start_offset(next(text.lines_len()));
                    (at..at, "a\n".repeat(1 + next(3000) * (step % 3)))
                }
                // Join lines across a range, sometimes across blocks.
                _ => {
                    let start = text.line_start_offset(next(text.lines_len()));
                    let end = (start + next(20_000)).min(text.len());
                    (start..end, String::new())
                }
            };
            text.replace(range.clone(), &new_text);
            wrapper._update(
                &text,
                &range,
                &Rope::from(new_text.as_str()),
                &mut |_, _, _| vec![],
            );
            let plain = wrapper.plain.as_ref().unwrap();
            let fresh = PlainLines::scan(&text);
            assert_eq!(
                (plain.rows, plain.longest_row, plain.longest_len),
                (fresh.rows, fresh.longest_row, fresh.longest_len),
                "step {step}"
            );
            assert!(plain.blocks.iter().all(|block| block.rows > 0));
        }
    }

    /// The longest-row summary stays exact when the previously-longest line is shrunk.
    #[test]
    fn test_longest_row_after_shrink() {
        let mut wrapper = TextWrapper::new(test_font(), px(14.), None);
        let mut text = Rope::from("aa\nthis is the longest line\nbb");
        wrapper._update(&text, &(0..text.len()), &text, &mut |_, _, _| vec![]);
        assert_eq!(wrapper.longest_row(), 1);

        // Shrink line 1 so line 2-equivalent isn't longest.
        // Make line 0 the longest now.
        let start = text.line_start_offset(0);
        let end = text.line_end_offset(0);
        let range = start..end;
        let new_text = "a very very long first line now";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut |_, _, _| vec![]);
        assert_eq!(wrapper.longest_row(), 0);
    }

    /// Editing the last line and deleting everything must keep the tree consistent.
    #[test]
    fn test_edit_last_line_and_full_delete() {
        let mut wrapper = TextWrapper::new(test_font(), px(14.), None);
        let mut text = Rope::from("one\ntwo\nthree");
        wrapper._update(&text, &(0..text.len()), &text, &mut |_, _, _| vec![]);
        assert_eq!(wrapper.lines_count(), 3);

        // Replace the last line only.
        let start = text.line_start_offset(2);
        let range = start..text.len();
        let new_text = "THREE EDITED";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut |_, _, _| vec![]);
        assert_eq!(wrapper.lines_count(), 3);
        assert_eq!(wrapper.line(2).unwrap().len(), "THREE EDITED".len());

        // Delete everything.
        let range = 0..text.len();
        text.replace(range.clone(), "");
        wrapper._update(&text, &range, &Rope::from(""), &mut |_, _, _| vec![]);
        assert_eq!(wrapper.lines_count(), 1);
        assert_eq!(wrapper.len(), 1);
        assert_eq!(wrapper.line(0).unwrap().wrapped_lines.as_slice(), [0..0]);
    }

    #[test]
    fn test_wrap_row_buffer_line_boundaries() {
        let mut wrapper = TextWrapper::new(test_font(), px(14.), None);
        wrapper.text = Rope::from("aa\nbbbb\nc");
        wrapper.lines = SumTree::from_iter(
            vec![
                LineItem {
                    len: 2,
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..2],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
                LineItem {
                    len: 4,
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..2, 2..4],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
                LineItem {
                    len: 1,
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..1],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
            ],
            &(),
        );

        assert_eq!(wrapper.lines_count(), 3);
        assert_eq!(wrapper.len(), 4);

        assert_eq!(wrapper.buffer_line_to_first_wrap_row(0), 0);
        assert_eq!(wrapper.buffer_line_to_first_wrap_row(1), 1);
        assert_eq!(wrapper.buffer_line_to_first_wrap_row(2), 3);
        assert_eq!(wrapper.buffer_line_to_first_wrap_row(3), 4);

        assert_eq!(wrapper.buffer_line_to_wrap_row_range(0), 0..1);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(1), 1..3);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(2), 3..4);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(3), 4..4);

        assert_eq!(wrapper.wrap_row_to_buffer_line(0), 0);
        assert_eq!(wrapper.wrap_row_to_buffer_line(1), 1);
        assert_eq!(wrapper.wrap_row_to_buffer_line(2), 1);
        assert_eq!(wrapper.wrap_row_to_buffer_line(3), 2);
        assert_eq!(wrapper.wrap_row_to_buffer_line(4), 2);
    }

    #[test]
    fn test_wrap_row_queries_after_incremental_splice() {
        let mut wrapper = TextWrapper::new(test_font(), px(14.), Some(px(10.)));
        let mut text = Rope::from("aa\nbbbb\nc");
        let mut fake_wrap_line = |line: &str, _wrap_width: Pixels, _: usize| {
            if line.len() > 2 {
                vec![Boundary {
                    ix: 2,
                    next_indent: 0,
                }]
            } else {
                vec![]
            }
        };

        wrapper._update(&text, &(0..text.len()), &text, &mut fake_wrap_line);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(0), 0..1);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(1), 1..3);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(2), 3..4);

        let range = text.line_start_offset(1)..text.line_end_offset(1);
        let new_text = "dd\neeee";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, &Rope::from(new_text), &mut fake_wrap_line);

        assert_eq!(wrapper.lines_count(), 4);
        assert_eq!(wrapper.len(), 5);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(0), 0..1);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(1), 1..2);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(2), 2..4);
        assert_eq!(wrapper.buffer_line_to_wrap_row_range(3), 4..5);
        assert_eq!(wrapper.wrap_row_to_buffer_line(0), 0);
        assert_eq!(wrapper.wrap_row_to_buffer_line(1), 1);
        assert_eq!(wrapper.wrap_row_to_buffer_line(2), 2);
        assert_eq!(wrapper.wrap_row_to_buffer_line(3), 2);
        assert_eq!(wrapper.wrap_row_to_buffer_line(4), 3);
    }

    #[test]
    fn test_line_layout() {
        let mut line_layout = LineLayout::new();

        let line1 = ShapedLine::default().with_len(100);
        let line2 = ShapedLine::default().with_len(50);
        let wrapped_lines = smallvec::smallvec![line1, line2];
        line_layout.set_wrapped_lines(wrapped_lines);
        assert_eq!(line_layout.len(), 150);
        assert_eq!(line_layout.wrapped_lines.len(), 2);
    }

    /// A layout context whose only load-bearing field is the line height.
    fn test_last_layout(line_height: Pixels) -> LastLayout {
        LastLayout {
            visible_range: 0..1,
            visible_buffer_lines: vec![0],
            visible_line_byte_offsets: vec![0],
            visible_top: px(0.),
            anchor_display_row: 0,
            visible_range_offset: 0..0,
            lines: Rc::new(vec![]),
            line_height,
            wrap_width: None,
            wrapping_indent: WrappingIndent::default(),
            line_number_width: px(0.),
            gutter_gap: px(0.),
            gutter_icon_width: px(0.),
            gutter_decorations_width: px(0.),
            ghost_lines: None,
            spacer_rows: Vec::new(),
            gutter_side: crate::Side::Left,
            gutter_order: crate::input::GutterColumn::DEFAULT_ORDER,
            text_origin_x: px(0.),
            gutter_origin_x: px(0.),
            text_width: px(0.),
            space_width: px(0.),
            cursor_bounds: None,
            text_align: TextAlign::Left,
            content_width: px(0.),
            masked: false,
        }
    }

    #[test]
    fn test_position_for_index_prefers_first_leading_empty_visual_line() {
        let mut line_layout = LineLayout::new();
        line_layout.set_wrapped_lines(smallvec::smallvec![
            ShapedLine::default(),
            ShapedLine::default(),
            ShapedLine::default().with_len(3),
        ]);

        assert_eq!(
            line_layout.position_for_index(0, &test_last_layout(px(20.)), false),
            Some(point(px(0.), px(0.)))
        );
    }

    #[test]
    fn clicking_past_a_wrapped_row_keeps_the_caret_on_that_row() {
        // One buffer line wrapped into two visual rows, splitting at byte 10.
        let mut line_layout = LineLayout::new();
        line_layout.set_wrapped_lines(smallvec::smallvec![
            ShapedLine::default().with_len(10),
            ShapedLine::default().with_len(5),
        ]);
        let last_layout = test_last_layout(px(20.));

        // Clicking past the last glyph of the first row resolves to the wrap boundary, which is
        // also the first offset of the second row -- hence the affinity.
        let (ix, line_end_affinity) = line_layout
            .closest_index_for_position(point(px(999.), px(5.)), &last_layout)
            .unwrap();
        assert_eq!(ix, 10);
        assert!(line_end_affinity);

        // Carrying that affinity is what keeps the caret on the row that was clicked; dropping it
        // is the bug -- the caret shows up one row below the pointer.
        assert_eq!(
            line_layout
                .position_for_index(ix, &last_layout, line_end_affinity)
                .map(|pos| pos.y),
            Some(px(0.))
        );
        assert_eq!(
            line_layout
                .position_for_index(ix, &last_layout, false)
                .map(|pos| pos.y),
            Some(px(20.))
        );

        // The final row owns the end of the line outright, so there is nothing to disambiguate.
        let (ix, line_end_affinity) = line_layout
            .closest_index_for_position(point(px(999.), px(25.)), &last_layout)
            .unwrap();
        assert_eq!(ix, 15);
        assert!(!line_end_affinity);
    }

    #[test]
    fn a_wrap_boundary_offset_resolves_to_the_row_the_caret_is_drawn_on() {
        let mut wrapper = TextWrapper::new(test_font(), px(14.), None);
        wrapper.text = Rope::from("first line\nthis one wraps");
        wrapper.lines = SumTree::from_iter(
            vec![
                LineItem {
                    len: Rope::from("first line").len(),
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..10],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
                LineItem {
                    len: Rope::from("this one wraps").len(),
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..9, 9..14],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
            ],
            &(),
        );

        // Offset 20 is the wrap boundary of the second buffer line: 11 (line start) + 9.
        // It is the last offset of wrap row 1 and the first of wrap row 2 at the same time, so
        // only the affinity can say which row a vertical move should step away from.
        assert_eq!(
            wrapper.offset_to_display_point_with_affinity(20, true),
            WrapDisplayPoint::new(1, 0, 9)
        );
        assert_eq!(
            wrapper.offset_to_display_point_with_affinity(20, false),
            WrapDisplayPoint::new(2, 1, 0)
        );
        assert_eq!(
            wrapper.offset_to_display_point(20),
            wrapper.offset_to_display_point_with_affinity(20, false)
        );

        // An offset that is not on a boundary is unaffected either way.
        for line_end_affinity in [false, true] {
            assert_eq!(
                wrapper.offset_to_display_point_with_affinity(23, line_end_affinity),
                WrapDisplayPoint::new(2, 1, 3)
            );
        }
    }

    #[test]
    fn test_offset_to_display_point() {
        let font = gpui::Font {
            family: "Arial".into(),
            weight: FontWeight::default(),
            style: FontStyle::Normal,
            features: FontFeatures::default(),
            fallbacks: None,
        };

        let mut wrapper = TextWrapper::new(font, px(14.), None);
        wrapper.text = Rope::from(
            "Hello, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。",
        );
        wrapper.lines = SumTree::from_iter(
            vec![
                // range: 0..15
                LineItem {
                    len: Rope::from("Hello, 世界!\r").len(),
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..15],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
                // range: 16..36
                LineItem {
                    len: Rope::from("This is second line.\n").len(),
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..10, 10..20],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
                // range: 37..56
                LineItem {
                    len: Rope::from("This is third line.\n").len(),
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..9, 9..15, 15..20],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
                // range: 57..79
                LineItem {
                    len: Rope::from("这里是第 4 行。").len(),
                    indent: 0,
                    wrapped_lines: smallvec::smallvec![0..22],
                    direction: LineDirection::Unknown,
                    valid_widths: WidthRange::empty(),
                    generation: 0,
                },
            ],
            &(),
        );

        assert_eq!(
            wrapper.offset_to_display_point(12),
            WrapDisplayPoint::new(0, 0, 12)
        );
        assert_eq!(
            wrapper.offset_to_display_point(15),
            WrapDisplayPoint::new(0, 0, 15)
        );

        assert_eq!(
            wrapper.offset_to_display_point(16),
            WrapDisplayPoint::new(1, 0, 0)
        );
        assert_eq!(
            wrapper.offset_to_display_point(21),
            WrapDisplayPoint::new(1, 0, 5)
        );
        assert_eq!(
            wrapper.offset_to_display_point(27),
            WrapDisplayPoint::new(2, 1, 1)
        );
        assert_eq!(
            wrapper.offset_to_display_point(37),
            WrapDisplayPoint::new(3, 0, 0)
        );
        assert_eq!(
            wrapper.offset_to_display_point(54),
            WrapDisplayPoint::new(5, 2, 2)
        );
        assert_eq!(
            wrapper.offset_to_display_point(59),
            WrapDisplayPoint::new(6, 0, 2)
        );

        assert_eq!(
            wrapper.display_point_to_offset(WrapDisplayPoint::new(6, 0, 2)),
            59
        );
        assert_eq!(
            wrapper.display_point_to_offset(WrapDisplayPoint::new(5, 2, 2)),
            54
        );
        assert_eq!(
            wrapper.display_point_to_offset(WrapDisplayPoint::new(3, 0, 0)),
            37
        );
        assert_eq!(
            wrapper.display_point_to_offset(WrapDisplayPoint::new(2, 1, 1)),
            27
        );
        assert_eq!(
            wrapper.display_point_to_offset(WrapDisplayPoint::new(1, 0, 5)),
            21
        );
        assert_eq!(
            wrapper.display_point_to_offset(WrapDisplayPoint::new(1, 0, 0)),
            16
        );
        assert_eq!(
            wrapper.display_point_to_offset(WrapDisplayPoint::new(0, 0, 15)),
            15
        );
    }

    #[test]
    fn test_wrapping_indent_same_keeps_indent_reserved() {
        let mut wrapper = TextWrapper::new(test_font(), px(14.0), Some(px(10.)));
        wrapper.wrapping_indent = WrappingIndent::Same;
        let text = Rope::from("  abcdefghijklmnopqrstuv");
        let mut fake_wrap_line = |line: &str, _wrap_width: Pixels, _: usize| {
            if line.starts_with(' ') {
                vec![Boundary {
                    ix: 5,
                    next_indent: 2,
                }]
            } else {
                let mut boundaries = vec![];
                let mut i = 8;
                while i < line.len() {
                    boundaries.push(Boundary {
                        ix: i,
                        next_indent: 0,
                    });
                    i += 8;
                }
                boundaries
            }
        };

        wrapper._update(&text, &(0..text.len()), &text, &mut fake_wrap_line);

        let line = wrapper.line(0).unwrap();
        assert_eq!(line.indent, 2);
        assert_eq!(line.wrapped_lines.as_slice(), [0..5, 5..24]);
    }

    #[test]
    fn test_wrapping_indent_none_continuation_lines_wrapped_at_full_width() {
        let mut wrapper = TextWrapper::new(test_font(), px(14.0), Some(px(10.)));
        wrapper.wrapping_indent = WrappingIndent::None;
        let text = Rope::from("  abcdefghijklmnopqrstuv");
        let mut fake_wrap_line = |line: &str, _wrap_width: Pixels, _: usize| {
            if line.starts_with(' ') {
                vec![Boundary {
                    ix: 5,
                    next_indent: 2,
                }]
            } else {
                let mut boundaries = vec![];
                let mut i = 8;
                while i < line.len() {
                    boundaries.push(Boundary {
                        ix: i,
                        next_indent: 0,
                    });
                    i += 8;
                }
                boundaries
            }
        };

        wrapper._update(&text, &(0..text.len()), &text, &mut fake_wrap_line);

        let line = wrapper.line(0).unwrap();
        assert_eq!(line.indent, 0);
        assert_eq!(line.wrapped_lines.as_slice(), [0..5, 5..13, 13..21, 21..24]);
    }

    #[test]
    fn a_paragraph_starts_at_the_edge_it_reads_from() {
        let row = |text: &str, width: f32| {
            let mut row = InputLine::from(ShapedLine::default());
            row.text = text.to_owned().into();
            row.width = px(width);
            row
        };
        // Arabic-Indic digits are weak, so the first strong character decides.
        let mut arabic = LineLayout::new()
            .inline_lines(smallvec::smallvec![row("١٢ مرحبا", 60.), row("hello", 40.)]);
        assert_eq!(arabic.start_align(), TextAlign::Right);
        arabic.align = arabic.start_align();
        assert_eq!(
            arabic.row_x(0, px(100.)),
            px(40.),
            "each row by its own width"
        );
        assert_eq!(arabic.row_x(1, px(100.)), px(60.));

        let english = LineLayout::new().inline_lines(smallvec::smallvec![row("hi مرحبا", 60.)]);
        assert_eq!(english.start_align(), TextAlign::Left);
        let neutral = LineLayout::new().inline_lines(smallvec::smallvec![row("12 !", 30.)]);
        assert_eq!(neutral.start_align(), TextAlign::Left);
    }

    #[test]
    fn test_wrap_indent_offsets_continuation_lines() {
        let mut line_layout = LineLayout::new();
        line_layout.set_wrapped_lines(smallvec::smallvec![
            ShapedLine::default().with_len(5),
            ShapedLine::default().with_len(10),
        ]);

        line_layout = line_layout.wrap_indent(px(20.0));

        let last_layout = LastLayout {
            visible_range: 0..1,
            visible_buffer_lines: vec![0],
            visible_line_byte_offsets: vec![0],
            visible_top: px(0.),
            anchor_display_row: 0,
            visible_range_offset: 0..0,
            lines: Rc::new(vec![]),
            line_height: px(20.0),
            wrap_width: Some(px(10.)),
            wrapping_indent: WrappingIndent::Same,
            line_number_width: px(0.),
            gutter_gap: px(0.),
            gutter_icon_width: px(0.),
            gutter_decorations_width: px(0.),
            ghost_lines: None,
            spacer_rows: Vec::new(),
            gutter_side: crate::Side::Left,
            gutter_order: crate::input::GutterColumn::DEFAULT_ORDER,
            text_origin_x: px(0.),
            gutter_origin_x: px(0.),
            text_width: px(0.),
            space_width: px(0.),
            cursor_bounds: None,
            text_align: TextAlign::Left,
            content_width: px(0.),
            masked: false,
        };

        assert_eq!(
            line_layout.position_for_index(0, &last_layout, false),
            Some(point(px(0.), px(0.))),
        );

        assert_eq!(
            line_layout.position_for_index(6, &last_layout, false),
            Some(point(px(20.), px(20.))),
        )
    }

    /// About 9 MB of prose in paragraphs of 500 to 3000 characters, separated by blank lines,
    /// the same for every run.
    #[cfg(target_os = "linux")]
    fn long_prose() -> Rope {
        const WORDS: &[&str] = &[
            "the",
            "of",
            "and",
            "a",
            "to",
            "in",
            "is",
            "was",
            "that",
            "for",
            "with",
            "his",
            "her",
            "they",
            "were",
            "had",
            "which",
            "from",
            "this",
            "would",
            "there",
            "their",
            "evening",
            "harbour",
            "remembered",
            "window",
            "quietly",
            "letters",
            "between",
            "although",
            "mountain",
            "distance",
            "afterwards",
            "conversation",
            "unexpected",
            "garden",
            "river",
            "morning",
            "silence",
            "towards",
            "nothing",
            "everything",
            "light",
            "station",
            "together",
            "whispered",
            "carefully",
            "beneath",
            "story",
        ];
        const TARGET_BYTES: usize = 9_000_000;
        // xorshift64: a fixed text without a dependency.
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut text = String::with_capacity(TARGET_BYTES + 4096);
        while text.len() < TARGET_BYTES {
            let target = 500 + (next() % 2501) as usize;
            let start = text.len();
            let mut sentence_start = true;
            while text.len() - start < target {
                let word = WORDS[(next() % WORDS.len() as u64) as usize];
                if sentence_start {
                    text.push_str(&word[..1].to_uppercase());
                    text.push_str(&word[1..]);
                } else {
                    text.push_str(word);
                }
                sentence_start = next() % 12 == 0;
                text.push_str(if sentence_start {
                    ". "
                } else if next() % 9 == 0 {
                    ", "
                } else {
                    " "
                });
            }
            text.truncate(text.trim_end().len());
            text.push_str("\n\n");
        }
        Rope::from(text)
    }

    /// Rows on screen in the timing tests: a 600 px viewport of 14 px text.
    #[cfg(target_os = "linux")]
    const SCREEN_ROWS: usize = 34;

    /// One frame's wrapping with the editor's wrap width at `width` and `top_line` at the top
    /// of the viewport, as `TextElement` prepaint does it: a screen of lines at once, then the
    /// others until the 4 ms of its `WRAP_BUDGET` from the start are spent, a screen below and
    /// above first.
    #[cfg(target_os = "linux")]
    pub(super) fn wrap_frame(
        wrapper: &mut TextWrapper,
        width: Pixels,
        top_line: usize,
        cx: &mut App,
    ) -> std::time::Duration {
        let start = std::time::Instant::now();
        let deadline = web_time::Instant::now() + std::time::Duration::from_millis(4);
        wrapper.begin_wrap_width(Some(width), cx);
        if wrapper.has_stale_rows() {
            let line_count = wrapper.lines_count();
            let mut rows = 0;
            let mut end = top_line;
            while end < line_count && rows < SCREEN_ROWS {
                wrapper.wrap_stale_rows(end..end + 1, None, cx);
                rows += wrapper.buffer_line_to_wrap_row_range(end).len();
                end += 1;
            }
            let margin = (end - top_line).max(1);
            for lines in [
                end..(end + margin).min(line_count),
                top_line.saturating_sub(margin)..top_line,
                end..line_count,
                0..top_line,
            ] {
                let end = lines.end;
                if wrapper.wrap_stale_rows(lines, Some(deadline), cx) < end {
                    break;
                }
            }
        }
        start.elapsed()
    }

    /// Frames from a wrap width or font change until no line waits.
    #[cfg(target_os = "linux")]
    pub(super) struct Frames {
        pub(super) first: std::time::Duration,
        /// The slowest frame after the first.
        pub(super) slowest: std::time::Duration,
        pub(super) total: std::time::Duration,
        pub(super) count: usize,
    }

    #[cfg(target_os = "linux")]
    impl std::fmt::Display for Frames {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let ms = |duration: std::time::Duration| duration.as_secs_f64() * 1000.;
            write!(
                f,
                "first frame {:.1} ms, slowest after it {:.1} ms, wrapped after {} frames, {:.0} ms of wrapping",
                ms(self.first),
                ms(self.slowest),
                self.count,
                ms(self.total),
            )
        }
    }

    /// [`wrap_frame`] until every line is wrapped at `width`.
    #[cfg(target_os = "linux")]
    pub(super) fn wrap_frames(
        wrapper: &mut TextWrapper,
        width: Pixels,
        top_line: usize,
        cx: &mut App,
    ) -> Frames {
        let first = wrap_frame(wrapper, width, top_line, cx);
        let mut frames = Frames {
            first,
            slowest: std::time::Duration::ZERO,
            total: first,
            count: 1,
        };
        while wrapper.has_stale_rows() {
            let frame = wrap_frame(wrapper, width, top_line, cx);
            frames.slowest = frames.slowest.max(frame);
            frames.total += frame;
            frames.count += 1;
        }
        frames
    }

    /// The whole text wrapped at once at `width`, as before #4911.
    #[cfg(target_os = "linux")]
    fn full_wrap(wrapper: &mut TextWrapper, width: Pixels, cx: &mut App) -> std::time::Duration {
        let start = std::time::Instant::now();
        wrapper.set_wrap_width(Some(width), cx);
        start.elapsed()
    }

    /// Wrapping time for a large text, with the native shaper: see #4911.
    ///
    /// Run it in a release build:
    /// `cargo test -p gpui-base --release --lib wrap_timing_on_long_prose -- --ignored --nocapture`
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "timing, minutes in a release build"]
    fn wrap_timing_on_long_prose() {
        use std::time::{Duration, Instant};

        let ms = |duration: Duration| duration.as_secs_f64() * 1000.;
        let text = long_prose();
        let paragraphs = text.lines_len().div_ceil(2);
        println!(
            "text: {:.1} MB, {} buffer lines, {} paragraphs",
            text.len() as f64 / 1e6,
            text.lines_len(),
            paragraphs,
        );

        let cx = shaping_test_context();
        for family in ["Liberation Sans", "Liberation Mono"] {
            cx.update(|cx| {
                let font = gpui::font(family);
                let mut wrapper = TextWrapper::new(font, px(14.), None);

                let start = Instant::now();
                wrapper.prepare_if_need(&text, cx);
                println!("{family}: rows without wrapping: {:.0} ms", ms(start.elapsed()));

                // The first layout shows the top of the text; the width changes, the middle.
                let frames = wrap_frames(&mut wrapper, px(919.84), 0, cx);
                println!(
                    "{family}: first layout None -> 919.84: {frames}, {} rows",
                    wrapper.len()
                );
                let middle = wrapper.lines_count() / 2;
                for (from, to) in [(919.84, 914.24), (914.24, 919.84), (919.84, 769.44)] {
                    let frames = wrap_frames(&mut wrapper, px(to), middle, cx);
                    println!("{family}: {from} -> {to}: {frames}, {} rows", wrapper.len());
                }

                // A drag: ten width changes in a row, one per frame, from 919.84.
                wrap_frames(&mut wrapper, px(919.84), middle, cx);
                let mut width = 919.84_f32;
                let mut slowest = Duration::ZERO;
                for _ in 0..10 {
                    width -= 3.;
                    slowest = slowest.max(wrap_frame(&mut wrapper, px(width), middle, cx));
                }
                let frames = wrap_frames(&mut wrapper, px(width), middle, cx);
                println!(
                    "{family}: drag of 10 width changes from 919.84 by -3 px: slowest frame {:.1} ms; then {frames}, {} rows",
                    ms(slowest),
                    wrapper.len()
                );

                // What the callers that still wrap at once (auto grow, `prewrap`) pay.
                let full = full_wrap(&mut wrapper, px(769.44), cx);
                println!(
                    "{family}: whole text at once {width} -> 769.44: {:.0} ms, {} rows",
                    ms(full),
                    wrapper.len()
                );
            });
        }
    }

    /// Wrapping time after a font size change, with the native shaper: see #5224.
    ///
    /// Run it in a release build:
    /// `cargo test -p gpui-base --release --lib font_size_timing_on_long_prose -- --ignored --nocapture`
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "timing, about a minute in a release build"]
    fn font_size_timing_on_long_prose() {
        let long = long_prose();
        let short = long.slice(0..long.clip_offset(1_400_000, Bias::Left));
        // Prose with curly quotes and accents, which take the non-ASCII path of `CharWidths`.
        let accented = short
            .to_string()
            .replace("evening", "soir\u{e9}e")
            .replace("whispered", "\u{201c}whispered\u{201d}")
            .replace("window", "fen\u{ea}tre");
        let short = Rope::from(short.to_string());
        let accented = Rope::from(accented);

        let cx = shaping_test_context();
        for (family, name, text) in [
            ("Liberation Mono", "1.4 MB", &short),
            ("Liberation Mono", "9 MB", &long),
            ("Liberation Mono", "1.4 MB accented", &accented),
            ("Liberation Sans", "1.4 MB", &short),
            ("Liberation Sans", "9 MB", &long),
        ] {
            cx.update(|cx| {
                let font = gpui::font(family);
                let width = px(919.84);
                let mut wrapper = TextWrapper::new(font.clone(), px(14.), Some(width));
                wrapper.prepare_if_need(text, cx);
                let middle = wrapper.lines_count() / 2;

                wrapper.begin_font(font, px(15.), cx);
                let frames = wrap_frames(&mut wrapper, width, middle, cx);
                println!(
                    "{family}, {name}: 14 -> 15 px: {frames}, {} rows",
                    wrapper.len()
                );
            });
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod large_prose_timing {
    use super::*;
    use gpui::px;
    use std::time::Instant;

    /// #4911: ~9 MB of long paragraphs. Run with
    /// `cargo test --release -p gpui-base --lib large_prose -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn large_prose_wrap_width_timing() {
        let family = std::env::var("WRAP_FONT").unwrap_or_else(|_| "DejaVu Sans".into());
        let words = [
            "the",
            "quiet",
            "river",
            "carried",
            "lanterns",
            "toward",
            "an",
            "unfamiliar",
            "harbour",
            "where",
            "nobody",
            "had",
            "waited",
            "for",
            "years",
            "and",
            "still",
            "morning",
            "came",
            "slowly",
            "over",
            "hills",
            "of",
            "grey",
            "stone",
            "while",
        ];
        let mut seed: u64 = 1;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut text = String::new();
        while text.len() < 9_000_000 {
            let target = 500 + (next() % 2500) as usize;
            let start = text.len();
            while text.len() - start < target {
                text.push_str(words[(next() % words.len() as u64) as usize]);
                text.push(if next() % 12 == 0 { '.' } else { ' ' });
            }
            text.push('\n');
        }
        let rope = Rope::from(text.as_str());
        let platform = gpui_platform::current_platform(true);
        let cx = gpui::TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            platform.text_system(),
        );
        cx.update(|cx| {
            let font = gpui::font(family.clone());
            let mut wrapper = TextWrapper::new(font, px(14.), None);
            wrapper.set_default_text(&rope);
            let t = Instant::now();
            wrapper.prepare_if_need(&rope, cx);
            eprintln!(
                "font {family}, {} bytes, {} lines",
                rope.len(),
                wrapper.lines_count()
            );
            eprintln!("prepare (no wrap): {:?}", t.elapsed());
            for width in [919.84, 914.24, 919.84, 769.44, 770.44] {
                let t = Instant::now();
                wrapper.set_wrap_width(Some(px(width)), cx);
                eprintln!(
                    "set_wrap_width {width}: {:?} rows {}",
                    t.elapsed(),
                    wrapper.len()
                );
            }
            // The same widths a frame at a time, as `TextElement` prepaint wraps them, with the
            // middle of the text on screen.
            let mut frames_wrapper = TextWrapper::new(gpui::font(family.clone()), px(14.), None);
            frames_wrapper.set_default_text(&rope);
            frames_wrapper.prepare_if_need(&rope, cx);
            let middle = frames_wrapper.lines_count() / 2;
            for width in [919.84, 914.24, 919.84, 769.44, 770.44] {
                let frames = super::tests::wrap_frames(&mut frames_wrapper, px(width), middle, cx);
                eprintln!("per frame {width}: {frames}, rows {}", frames_wrapper.len());
            }
            eprintln!(
                "monospace detected: {:?}",
                wrapper.monospace.as_ref().map(|m| m.is_some())
            );
            let mut probe = TextWrapper::new(gpui::font(family.clone()), px(14.), Some(px(900.)));
            probe._initialized = true;
            let t = Instant::now();
            probe._update(&rope, &(0..rope.len()), &rope, &mut |_, _, _| vec![]);
            eprintln!("tree only (no wrapping): {:?}", t.elapsed());
            let ts = gpui::WindowTextSystem::new(cx.text_system().clone());
            let font = gpui::font(family.clone());
            let t = Instant::now();
            for line in text.lines() {
                let _ = ts.layout_line(
                    line,
                    px(14.),
                    &[gpui::TextRun {
                        len: line.len(),
                        font: font.clone(),
                        color: gpui::black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
            }
            eprintln!("shape every line once: {:?}", t.elapsed());
        });
    }
}
