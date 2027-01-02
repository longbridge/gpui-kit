use std::ops::Range;

use ropey::{LineType, Rope, RopeSlice};
use sum_tree::Bias;
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete, UnicodeSegmentation};

/// Parser-independent byte/row/column position used for incremental edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Point {
    pub row: usize,
    pub column: usize,
}

impl Point {
    pub fn new(row: usize, column: usize) -> Self {
        Self { row, column }
    }
}

/// Parser-independent description of an incremental text replacement.
#[derive(Debug, Clone, Copy)]
pub struct InputEdit {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start_position: Point,
    pub old_end_position: Point,
    pub new_end_position: Point,
}

use lsp_types::Position;

/// An iterator over the lines of a `Rope`.
pub struct RopeLines<'a> {
    rope: &'a Rope,
    row: usize,
    end_row: usize,
}

impl<'a> RopeLines<'a> {
    /// Create a new `RopeLines` iterator.
    pub fn new(rope: &'a Rope) -> Self {
        let end_row = rope.lines_len();
        Self {
            row: 0,
            end_row,
            rope,
        }
    }
}
impl<'a> Iterator for RopeLines<'a> {
    type Item = RopeSlice<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.row >= self.end_row {
            return None;
        }

        let line = self.rope.slice_line(self.row);
        self.row += 1;
        Some(line)
    }

    #[inline]
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        self.row = self.row.saturating_add(n).min(self.end_row);
        self.next()
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.end_row - self.row;
        (len, Some(len))
    }
}

impl std::iter::ExactSizeIterator for RopeLines<'_> {}
impl std::iter::FusedIterator for RopeLines<'_> {}

/// An extension trait for [`Rope`] to provide additional utility methods.
pub trait RopeExt {
    /// Start offset of the line at the given row (0-based) index.
    ///
    /// # Example
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    ///
    /// let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// assert_eq!(rope.line_start_offset(0), 0);
    /// assert_eq!(rope.line_start_offset(1), 6);
    /// ```
    fn line_start_offset(&self, row: usize) -> usize;

    /// Line the end offset (including `\n`) of the line at the given row (0-based) index.
    ///
    /// Return the end of the rope if the row is out of bounds.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// assert_eq!(rope.line_end_offset(0), 5); // "Hello\n"
    /// assert_eq!(rope.line_end_offset(1), 12); // "World\r\n"
    /// ```
    fn line_end_offset(&self, row: usize) -> usize;

    /// Return a line slice at the given row (0-based) index. including `\r` if present, but not `\n`.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// assert_eq!(rope.slice_line(0).to_string(), "Hello");
    /// assert_eq!(rope.slice_line(1).to_string(), "World\r");
    /// assert_eq!(rope.slice_line(2).to_string(), "This is a test 中文");
    /// assert_eq!(rope.slice_line(6).to_string(), ""); // out of bounds
    /// ```
    fn slice_line(&self, row: usize) -> RopeSlice<'_>;

    /// Return a slice of rows in the given range (0-based, end exclusive).
    ///
    /// If the range is out of bounds, it will be clamped to the valid range.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// assert_eq!(rope.slice_lines(0..2).to_string(), "Hello\nWorld\r");
    /// assert_eq!(rope.slice_lines(1..3).to_string(), "World\r\nThis is a test 中文");
    /// assert_eq!(rope.slice_lines(2..5).to_string(), "This is a test 中文\nRope");
    /// assert_eq!(rope.slice_lines(3..10).to_string(), "Rope");
    /// assert_eq!(rope.slice_lines(5..10).to_string(), ""); // out of bounds
    /// ```
    fn slice_lines(&self, rows_range: Range<usize>) -> RopeSlice<'_>;

    /// Return an iterator over all lines in the rope.
    ///
    /// Each line slice includes `\r` if present, but not `\n`.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// let lines: Vec<_> = rope.iter_lines().map(|r| r.to_string()).collect();
    /// assert_eq!(lines, vec!["Hello", "World\r", "This is a test 中文", "Rope"]);
    /// ```
    fn iter_lines(&self) -> RopeLines<'_>;

    /// Return the number of lines in the rope.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// assert_eq!(rope.lines_len(), 4);
    /// ```
    fn lines_len(&self) -> usize;

    /// Return the length of the row (0-based) in characters, including `\r` if present, but not `\n`.
    ///
    /// If the row is out of bounds, return 0.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// assert_eq!(rope.line_len(0), 5); // "Hello"
    /// assert_eq!(rope.line_len(1), 6); // "World\r"
    /// assert_eq!(rope.line_len(2), 21); // "This is a test 中文"
    /// assert_eq!(rope.line_len(4), 0); // out of bounds
    /// ```
    fn line_len(&self, row: usize) -> usize;

    /// Replace the text in the given byte range with new text.
    ///
    /// # Panics
    ///
    /// - If the range is not on char boundary.
    /// - If the range is out of bounds.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let mut rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
    /// rope.replace(6..11, "Universe");
    /// assert_eq!(rope.to_string(), "Hello\nUniverse\r\nThis is a test 中文\nRope");
    /// ```
    fn replace(&mut self, range: Range<usize>, new_text: &str);

    /// Get char at the given offset (byte).
    ///
    /// - If the offset is in the middle of a multi-byte character will panic.
    /// - If the offset is out of bounds, return None.
    fn char_at(&self, offset: usize) -> Option<char>;

    /// Get the byte offset from the given line, column [`Position`] (0-based).
    ///
    /// The column is in characters.
    fn position_to_offset(&self, line_col: &Position) -> usize;

    /// Get the line, column [`Position`] (0-based) from the given byte offset.
    ///
    /// The column is in characters.
    fn offset_to_position(&self, offset: usize) -> Position;

    /// Get point (row, column) from the given byte offset.
    ///
    /// The column is in bytes.
    fn offset_to_point(&self, offset: usize) -> Point;

    /// Get byte offset from the given point (row, column).
    ///
    /// The column is 0-based in bytes.
    fn point_to_offset(&self, point: Point) -> usize;

    /// Get the word byte range at the given byte offset (0-based).
    fn word_range(&self, offset: usize) -> Option<Range<usize>>;

    /// Get word at the given byte offset (0-based).
    fn word_at(&self, offset: usize) -> String;

    /// Convert offset in UTF-16 to byte offset (0-based).
    ///
    /// Runs in O(log N) time.
    fn offset_utf16_to_offset(&self, offset_utf16: usize) -> usize;

    /// Convert byte offset (0-based) to offset in UTF-16.
    ///
    /// Runs in O(log N) time.
    fn offset_to_offset_utf16(&self, offset: usize) -> usize;

    /// Get a clipped offset (avoid in a char boundary).
    ///
    /// - If Bias::Left and inside the char boundary, return the ix - 1;
    /// - If Bias::Right and in inside char boundary, return the ix + 1;
    /// - Otherwise return the ix.
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// use sum_tree::Bias;
    ///
    /// let rope = Rope::from("Hello 中文🎉 test\nRope");
    /// assert_eq!(rope.clip_offset(5, Bias::Left), 5);
    /// // Inside multi-byte character '中' (3 bytes)
    /// assert_eq!(rope.clip_offset(7, Bias::Left), 6);
    /// assert_eq!(rope.clip_offset(7, Bias::Right), 9);
    /// ```
    fn clip_offset(&self, offset: usize, bias: Bias) -> usize;

    /// Convert offset in characters to byte offset (0-based).
    ///
    /// Run in O(n) time.
    ///
    /// # Example
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("a 中文🎉 test\nRope");
    /// assert_eq!(rope.char_index_to_offset(0), 0);
    /// assert_eq!(rope.char_index_to_offset(1), 1);
    /// assert_eq!(rope.char_index_to_offset(3), "a 中".len());
    /// assert_eq!(rope.char_index_to_offset(5), "a 中文🎉".len());
    /// ```
    fn char_index_to_offset(&self, char_index: usize) -> usize;

    /// Convert byte offset (0-based) to offset in characters.
    ///
    /// Run in O(n) time.
    ///
    /// # Example
    ///
    /// ```
    /// use gpui_base::input::{Rope, RopeExt};
    /// let rope = Rope::from("a 中文🎉 test\nRope");
    /// assert_eq!(rope.offset_to_char_index(0), 0);
    /// assert_eq!(rope.offset_to_char_index(1), 1);
    /// assert_eq!(rope.offset_to_char_index(3), 3);
    /// assert_eq!(rope.offset_to_char_index(4), 3);
    /// ```
    fn offset_to_char_index(&self, offset: usize) -> usize;
}

impl RopeExt for Rope {
    fn slice_line(&self, row: usize) -> RopeSlice<'_> {
        let total_lines = self.lines_len();
        if row >= total_lines {
            return self.slice(0..0);
        }

        let line = self.line(row, LineType::LF);
        if line.len() > 0 {
            let line_end = line.len() - 1;
            if line.is_char_boundary(line_end) && line.char(line_end) == '\n' {
                return line.slice(..line_end);
            }
        }

        line
    }

    fn slice_lines(&self, rows_range: Range<usize>) -> RopeSlice<'_> {
        let start = self.line_start_offset(rows_range.start);
        let end = self.line_end_offset(rows_range.end.saturating_sub(1));
        self.slice(start..end)
    }

    fn iter_lines(&self) -> RopeLines<'_> {
        RopeLines::new(&self)
    }

    fn line_len(&self, row: usize) -> usize {
        self.slice_line(row).len()
    }

    fn line_start_offset(&self, row: usize) -> usize {
        self.point_to_offset(Point::new(row, 0))
    }

    fn offset_to_point(&self, offset: usize) -> Point {
        let offset = self.clip_offset(offset, Bias::Left);
        let row = self.byte_to_line_idx(offset, LineType::LF);
        let line_start = self.line_to_byte_idx(row, LineType::LF);
        let column = offset.saturating_sub(line_start);
        Point::new(row, column)
    }

    fn point_to_offset(&self, point: Point) -> usize {
        if point.row >= self.lines_len() {
            return self.len();
        }

        let line_start = self.line_to_byte_idx(point.row, LineType::LF);
        line_start + point.column
    }

    fn position_to_offset(&self, pos: &Position) -> usize {
        let line = self.slice_line(pos.line as usize);
        // Clamp out-of-range columns, then use Ropey's index to avoid rescanning long lines.
        self.line_start_offset(pos.line as usize)
            + line.char_to_byte_idx((pos.character as usize).min(line.len_chars()))
    }

    fn offset_to_position(&self, offset: usize) -> Position {
        let point = self.offset_to_point(offset);
        let line = self.slice_line(point.row);
        let offset = line.utf16_to_byte_idx(line.byte_to_utf16_idx(point.column));
        let character = line.slice(..offset).chars().count();
        Position::new(point.row as u32, character as u32)
    }

    fn line_end_offset(&self, row: usize) -> usize {
        if row > self.lines_len() {
            return self.len();
        }

        self.line_start_offset(row) + self.line_len(row)
    }

    fn lines_len(&self) -> usize {
        self.len_lines(LineType::LF)
    }

    fn char_at(&self, offset: usize) -> Option<char> {
        if offset > self.len() {
            return None;
        }

        self.get_char(offset).ok()
    }

    fn word_range(&self, offset: usize) -> Option<Range<usize>> {
        if offset >= self.len() {
            return None;
        }

        let mut left = String::new();
        let offset = self.clip_offset(offset, Bias::Left);
        for c in self.chars_at(offset).reversed() {
            if is_word_char(c) {
                left.insert(0, c);
            } else {
                break;
            }
        }
        let start = offset.saturating_sub(left.len());

        let right = self
            .chars_at(offset)
            .take_while(|c| is_word_char(*c))
            .collect::<String>();

        let end = offset + right.len();

        if start == end { None } else { Some(start..end) }
    }

    fn word_at(&self, offset: usize) -> String {
        if let Some(range) = self.word_range(offset) {
            self.slice(range).to_string()
        } else {
            String::new()
        }
    }

    #[inline]
    fn offset_utf16_to_offset(&self, offset_utf16: usize) -> usize {
        if offset_utf16 > self.len_utf16() {
            return self.len();
        }

        self.utf16_to_byte_idx(offset_utf16)
    }

    #[inline]
    fn offset_to_offset_utf16(&self, offset: usize) -> usize {
        if offset > self.len() {
            return self.len_utf16();
        }

        self.byte_to_utf16_idx(offset)
    }

    fn replace(&mut self, range: Range<usize>, new_text: &str) {
        let range =
            self.clip_offset(range.start, Bias::Left)..self.clip_offset(range.end, Bias::Right);
        self.remove(range.clone());
        self.insert(range.start, new_text);
    }

    fn clip_offset(&self, offset: usize, bias: Bias) -> usize {
        if offset > self.len() {
            return self.len();
        }

        if self.is_char_boundary(offset) {
            return offset;
        }

        if bias == Bias::Left {
            self.floor_char_boundary(offset)
        } else {
            self.ceil_char_boundary(offset)
        }
    }

    fn char_index_to_offset(&self, char_offset: usize) -> usize {
        self.chars().take(char_offset).map(|c| c.len_utf8()).sum()
    }

    fn offset_to_char_index(&self, offset: usize) -> usize {
        let offset = self.clip_offset(offset, Bias::Right);
        self.slice(..offset).chars().count()
    }
}

/// Whether `c` continues a word: a letter, digit, `_`, or a combining mark.
///
/// A combining mark belongs to the character it modifies, so a word read for
/// hover or go-to-definition keeps it instead of stopping at the base letter.
pub(crate) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::NSM
}

/// The start of the grapheme cluster before `offset`, or of the cluster `offset` is inside.
pub(crate) fn previous_grapheme_boundary(rope: &Rope, offset: usize) -> usize {
    let offset = rope.clip_offset(offset, Bias::Right);
    if offset == 0 {
        return 0;
    }
    let mut cursor = GraphemeCursor::new(offset, rope.len(), true);
    let (mut chunk, mut chunk_start) = rope.chunk(offset - 1);
    loop {
        match cursor.prev_boundary(chunk, chunk_start) {
            Ok(boundary) => return boundary.unwrap_or(0),
            Err(GraphemeIncomplete::PrevChunk) => {
                (chunk, chunk_start) = rope.chunk(chunk_start - 1);
            }
            Err(GraphemeIncomplete::PreContext(end)) => {
                let (context, context_start) = rope.chunk(end - 1);
                cursor.provide_context(context, context_start);
            }
            Err(_) => return rope.clip_offset(offset - 1, Bias::Left),
        }
    }
}

/// The end of the grapheme cluster at `offset`, or of the cluster `offset` is inside.
pub(crate) fn next_grapheme_boundary(rope: &Rope, offset: usize) -> usize {
    let offset = rope.clip_offset(offset, Bias::Left);
    if offset >= rope.len() {
        return rope.len();
    }
    let mut cursor = GraphemeCursor::new(offset, rope.len(), true);
    let (mut chunk, mut chunk_start) = rope.chunk(offset);
    loop {
        match cursor.next_boundary(chunk, chunk_start) {
            Ok(boundary) => return boundary.unwrap_or(rope.len()),
            Err(GraphemeIncomplete::NextChunk) => {
                (chunk, chunk_start) = rope.chunk(chunk_start + chunk.len());
            }
            Err(GraphemeIncomplete::PreContext(end)) => {
                let (context, context_start) = rope.chunk(end - 1);
                cursor.provide_context(context, context_start);
            }
            Err(_) => return rope.clip_offset(offset + 1, Bias::Right),
        }
    }
}

/// The start byte offset of the previous word before `offset`.
///
/// Matches `UnicodeSegmentation::split_word_bound_indices` over `rope[..offset]`,
/// scanning only the local chunks around `offset` instead of materializing the
/// full prefix into a `String`.
pub(crate) fn previous_word_start(rope: &Rope, offset: usize) -> usize {
    let mut end = rope.clip_offset(offset, Bias::Left);
    if end == 0 {
        return 0;
    }

    // Skip trailing ASCII whitespace without allocating. Keeping the chunk lets
    // the common single-chunk path avoid a second rope lookup.
    let (chunk, chunk_start) = loop {
        let (chunk, chunk_start) = rope.chunk(end - 1);
        let bytes = &chunk.as_bytes()[..end - chunk_start];
        if let Some(last_non_ws) = bytes.iter().rposition(|b| !b.is_ascii_whitespace()) {
            end = chunk_start + last_non_ws + 1;
            break (chunk, chunk_start);
        }
        end = chunk_start;
        if end == 0 {
            return 0;
        }
    };

    // Fast path: segment inside the current chunk without allocating.
    let local_end = end - chunk_start;
    if let Some(local_start) = find_previous_word_start_in_slice(&chunk[..local_end], || {
        is_after_newline(rope, chunk_start)
    }) {
        return chunk_start + local_start;
    }

    // Slow path: the word or its UAX #29 lookbehind context crosses the chunk
    // boundary. Grow a local window backwards exponentially until a proven
    // UAX #29 barrier or document start is reached.
    const INITIAL_WINDOW: usize = 256;
    let mut window_len = (end - chunk_start).saturating_add(INITIAL_WINDOW);
    let mut buf = String::new();
    loop {
        let raw_start = end.saturating_sub(window_len);
        let window_start = rope.clip_offset(raw_start, Bias::Left);
        copy_slice_into(rope, window_start..end, &mut buf);

        if let Some(local_start) =
            find_previous_word_start_in_slice(&buf, || is_after_newline(rope, window_start))
        {
            return window_start + local_start;
        }

        if window_start == 0 {
            return 0;
        }
        window_len = window_len.saturating_mul(2);
    }
}

/// The end byte offset of the next word after `offset`.
///
/// Matches `UnicodeSegmentation::split_word_bound_indices` over `rope[offset..]`,
/// scanning only the local chunks around `offset` instead of materializing the
/// full suffix into a `String`.
pub(crate) fn next_word_end(rope: &Rope, offset: usize) -> usize {
    let len = rope.len();
    let mut cursor = rope.clip_offset(offset, Bias::Left);
    if cursor >= len {
        return len;
    }

    // Skip leading ASCII whitespace without allocating. Keep the byte offset of
    // the last skipped whitespace character so a following non-ASCII Extend /
    // Format / ZWJ (e.g. `" \u{0301}"`) still merges under UAX #29 WB4.
    let mut last_ws: Option<usize> = None;
    let (chunk, chunk_start) = loop {
        let (chunk, chunk_start) = rope.chunk(cursor);
        let rel = cursor - chunk_start;
        let bytes = &chunk.as_bytes()[rel..];
        if let Some(first_non_ws) = bytes.iter().position(|b| !b.is_ascii_whitespace()) {
            if first_non_ws > 0 {
                last_ws = Some(cursor + first_non_ws - 1);
            }
            cursor += first_non_ws;
            break (chunk, chunk_start);
        }
        if !bytes.is_empty() {
            last_ws = Some(chunk_start + chunk.len() - 1);
        }
        cursor = chunk_start + chunk.len();
        if cursor >= len {
            return len;
        }
    };

    // Non-whitespace ASCII bytes never attach to a preceding ASCII whitespace
    // character under UAX #29, so they can start directly at `cursor`.
    let scan_start = match last_ws {
        Some(ws_pos) if !chunk.as_bytes()[cursor - chunk_start].is_ascii() => ws_pos,
        _ => cursor,
    };

    // Fast path: segment inside the current chunk without allocating.
    if scan_start >= chunk_start {
        let local = &chunk[scan_start - chunk_start..];
        let at_eof = chunk_start + chunk.len() == len;
        if let Some(local_end) = find_next_word_end_in_slice(local, at_eof) {
            return scan_start + local_end;
        }
    }

    // Slow path: the word or its UAX #29 lookahead crosses the chunk boundary.
    const INITIAL_WINDOW: usize = 256;
    let mut window_len = (chunk_start + chunk.len())
        .saturating_sub(scan_start)
        .saturating_add(INITIAL_WINDOW);
    let mut buf = String::new();
    loop {
        let raw_end = scan_start.saturating_add(window_len).min(len);
        let window_end = rope.clip_offset(raw_end, Bias::Right);
        let at_eof = window_end == len;
        copy_slice_into(rope, scan_start..window_end, &mut buf);

        if let Some(local_end) = find_next_word_end_in_slice(&buf, at_eof) {
            return scan_start + local_end;
        }

        if at_eof {
            return len;
        }
        window_len = window_len.saturating_mul(2);
    }
}

fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

fn is_after_newline(rope: &Rope, pos: usize) -> bool {
    if pos == 0 {
        return true;
    }
    let (chunk, chunk_start) = rope.chunk(pos - 1);
    chunk.as_bytes()[pos - 1 - chunk_start] == b'\n'
}

fn copy_slice_into(rope: &Rope, range: Range<usize>, buf: &mut String) {
    buf.clear();
    buf.reserve(range.len());
    for chunk in rope.slice(range).chunks() {
        buf.push_str(chunk);
    }
}

fn find_previous_word_start_in_slice(
    slice: &str,
    at_boundary: impl FnOnce() -> bool,
) -> Option<usize> {
    let mut bounds = UnicodeSegmentation::split_word_bound_indices(slice);
    let (target_start, target_word) = bounds.rfind(|(_, s)| !s.trim_start().is_empty())?;

    // ASCII whitespace immediately before `target_start` unconditionally resets
    // UAX #29 word context (including lookbehind-2 and Regional Indicator parity).
    if target_start > 0 && slice.as_bytes()[target_start - 1].is_ascii_whitespace() {
        return Some(target_start);
    }

    if at_boundary() {
        return Some(target_start);
    }

    // Three preceding segments ensure both lookbehind-2 base characters lie
    // inside `slice` even if segment 0 started mid-Extend. Regional Indicator
    // runs also require a non-RI segment strictly after segment 0 to anchor
    // their pairing parity.
    let target_is_ri = target_word
        .chars()
        .next()
        .is_some_and(is_regional_indicator);
    let mut preceding = 0usize;
    let mut saw_non_ri_anchor = !target_is_ri;
    let mut prev_seg_was_non_ri = false;

    while let Some((_, seg)) = bounds.next_back() {
        preceding += 1;
        if prev_seg_was_non_ri {
            saw_non_ri_anchor = true;
        }
        prev_seg_was_non_ri = seg
            .chars()
            .next()
            .is_some_and(|c| !is_regional_indicator(c));

        if preceding >= 3 && saw_non_ri_anchor {
            return Some(target_start);
        }
    }

    None
}

fn find_next_word_end_in_slice(slice: &str, at_eof: bool) -> Option<usize> {
    let mut bounds = UnicodeSegmentation::split_word_bound_indices(slice);
    let (start, word) = bounds.find(|(_, s)| !s.trim_start().is_empty())?;
    let end = start + word.len();
    if at_eof {
        return Some(end);
    }

    // Confirm trailing text past `slice` cannot extend `word` (e.g. WB6/WB7b/WB12
    // lookahead of two base characters, or `word` continuing across the cut).
    let Some((_, next1)) = bounds.next() else {
        return None;
    };
    if next1
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_whitespace)
        || bounds.next().is_some()
    {
        Some(end)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Point, next_grapheme_boundary, next_word_end, previous_grapheme_boundary,
        previous_word_start,
    };
    use ropey::Rope;
    use sum_tree::Bias;

    use crate::input::{Position, RopeExt};

    #[test]
    fn test_slice_line() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        assert_eq!(rope.slice_line(0).to_string(), "Hello");
        assert_eq!(rope.slice_line(1).to_string(), "World\r");
        assert_eq!(rope.slice_line(2).to_string(), "This is a test 中文");
        assert_eq!(rope.slice_line(3).to_string(), "Rope");

        // over bounds
        assert_eq!(rope.slice_line(6).to_string(), "");

        // only have \r end
        let rope = Rope::from("Hello\r");
        assert_eq!(rope.slice_line(0).to_string(), "Hello\r");
        assert_eq!(rope.slice_line(1).to_string(), "");
    }

    #[test]
    fn test_lines_len() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        assert_eq!(rope.lines_len(), 4);
        let rope = Rope::from("");
        assert_eq!(rope.lines_len(), 1);
        let rope = Rope::from("Single line");
        assert_eq!(rope.lines_len(), 1);

        // only have \r end
        let rope = Rope::from("Hello\r");
        assert_eq!(rope.lines_len(), 1);
    }

    #[test]
    fn test_lines() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope\r");
        let lines: Vec<_> = rope.iter_lines().map(|r| r.to_string()).collect();
        assert_eq!(
            lines,
            vec!["Hello", "World\r", "This is a test 中文", "Rope\r"]
        );
    }

    #[test]
    fn test_eq() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        assert!(rope.eq(&Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope")));
        assert!(!rope.eq(&Rope::from("Hello\nWorld")));

        let rope1 = rope.clone();
        assert!(rope.eq(&rope1));
    }

    #[test]
    fn test_iter_lines() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        let lines: Vec<_> = rope
            .iter_lines()
            .skip(1)
            .take(2)
            .map(|r| r.to_string())
            .collect();
        assert_eq!(lines, vec!["World\r", "This is a test 中文"]);
    }

    #[test]
    fn skipping_past_the_last_line_leaves_an_exact_empty_iterator() {
        let rope = Rope::from("one\ntwo\nthree");
        let mut lines = rope.iter_lines();
        assert_eq!(lines.nth(1).unwrap().to_string(), "two");
        assert_eq!(lines.len(), 1);
        assert!(lines.nth(2).is_none());
        assert_eq!(lines.size_hint(), (0, Some(0)));
        assert!(lines.nth(usize::MAX).is_none());
        assert_eq!(lines.len(), 0);
        assert!(lines.next().is_none());
    }

    #[test]
    fn test_line_start_end_offset() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        assert_eq!(rope.line_start_offset(0), 0);
        assert_eq!(rope.line_end_offset(0), 5);

        assert_eq!(rope.line_start_offset(1), 6);
        assert_eq!(rope.line_end_offset(1), 12);

        assert_eq!(rope.line_start_offset(2), 13);
        assert_eq!(rope.line_end_offset(2), 34);

        assert_eq!(rope.line_start_offset(3), 35);
        assert_eq!(rope.line_end_offset(3), 39);

        assert_eq!(rope.line_start_offset(4), 39);
        assert_eq!(rope.line_end_offset(4), 39);
    }

    #[test]
    fn test_line_column() {
        let rope = Rope::from("a 中文🎉 test\nRope");
        assert_eq!(rope.position_to_offset(&Position::new(0, 3)), "a 中".len());
        assert_eq!(
            rope.position_to_offset(&Position::new(0, 5)),
            "a 中文🎉".len()
        );
        assert_eq!(
            rope.position_to_offset(&Position::new(1, 1)),
            "a 中文🎉 test\nR".len()
        );
        assert_eq!(
            rope.position_to_offset(&Position::new(0, u32::MAX)),
            "a 中文🎉 test".len()
        );

        assert_eq!(
            rope.offset_to_position("a 中文🎉 test\nR".len()),
            Position::new(1, 1)
        );
        assert_eq!(
            rope.offset_to_position("a 中文🎉".len()),
            Position::new(0, 5)
        );
    }

    #[test]
    fn test_offset_to_point() {
        let rope = Rope::from("a 中文🎉 test\nRope");
        assert_eq!(rope.offset_to_point(0), Point::new(0, 0));
        assert_eq!(rope.offset_to_point(1), Point::new(0, 1));
        assert_eq!(rope.offset_to_point("a 中".len()), Point::new(0, 5));
        assert_eq!(rope.offset_to_point("a 中文🎉".len()), Point::new(0, 12));
        assert_eq!(
            rope.offset_to_point("a 中文🎉 test\nR".len()),
            Point::new(1, 1)
        );
    }

    #[test]
    fn test_point_to_offset() {
        let rope = Rope::from("a 中文🎉 test\nRope");
        assert_eq!(rope.point_to_offset(Point::new(0, 0)), 0);
        assert_eq!(rope.point_to_offset(Point::new(0, 1)), 1);
        assert_eq!(rope.point_to_offset(Point::new(0, 5)), "a 中".len());
        assert_eq!(rope.point_to_offset(Point::new(0, 12)), "a 中文🎉".len());
        assert_eq!(
            rope.point_to_offset(Point::new(1, 1)),
            "a 中文🎉 test\nR".len()
        );
    }

    #[test]
    fn test_char_at() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文🎉\nRope");
        assert_eq!(rope.char_at(0), Some('H'));
        assert_eq!(rope.char_at(5), Some('\n'));
        assert_eq!(rope.char_at(13), Some('T'));
        assert_eq!(rope.char_at(28), Some('中'));
        assert_eq!(rope.char_at(34), Some('🎉'));
        assert_eq!(rope.char_at(38), Some('\n'));
        assert_eq!(rope.char_at(50), None);
    }

    #[test]
    fn test_word_at() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文 世界\nRope");
        assert_eq!(rope.word_at(0), "Hello");
        assert_eq!(rope.word_range(0), Some(0..5));
        assert_eq!(rope.word_at(8), "World");
        assert_eq!(rope.word_range(8), Some(6..11));
        assert_eq!(rope.word_at(12), "");
        assert_eq!(rope.word_range(12), None);
        assert_eq!(rope.word_at(13), "This");
        assert_eq!(rope.word_range(13), Some(13..17));
        assert_eq!(rope.word_at(31), "中文");
        assert_eq!(rope.word_range(31), Some(28..34));
        assert_eq!(rope.word_at(38), "世界");
        assert_eq!(rope.word_range(38), Some(35..41));
        assert_eq!(rope.word_at(44), "Rope");
        assert_eq!(rope.word_range(44), Some(42..46));
        assert_eq!(rope.word_at(45), "Rope");
    }

    #[test]
    fn test_word_at_keeps_combining_marks() {
        // A decomposed accent is part of the word it modifies.
        let rope = Rope::from("cafe\u{301} time");
        assert_eq!(rope.word_range(4), Some(0..6));
        assert_eq!(rope.word_at(4), "cafe\u{301}");
        assert_eq!(rope.word_at(0), "cafe\u{301}");
        // Standing right after the word, before the space, still reads it.
        assert_eq!(rope.word_range(6), Some(0..6));

        // Hebrew niqqud and Arabic harakat are combining marks too.
        let rope = Rope::from("שָׁלוֹם world");
        assert_eq!(rope.word_at(2), "שָׁלוֹם");
        let rope = Rope::from("مَرْحَبًا!");
        assert_eq!(rope.word_at(1), "مَرْحَبًا");
    }

    #[test]
    fn test_offset_utf16_conversion() {
        let rope = Rope::from("hello 中文🎉 test\nRope");
        assert_eq!(rope.offset_to_offset_utf16("hello".len()), 5);
        assert_eq!(rope.offset_to_offset_utf16("hello 中".len()), 7);
        assert_eq!(rope.offset_to_offset_utf16("hello 中文".len()), 8);
        assert_eq!(rope.offset_to_offset_utf16("hello 中文🎉".len()), 10);
        assert_eq!(rope.offset_to_offset_utf16(100), 20);

        assert_eq!(rope.offset_utf16_to_offset(5), "hello".len());
        assert_eq!(rope.offset_utf16_to_offset(7), "hello 中".len());
        assert_eq!(rope.offset_utf16_to_offset(8), "hello 中文".len());
        assert_eq!(rope.offset_utf16_to_offset(10), "hello 中文🎉".len());
        assert_eq!(rope.offset_utf16_to_offset(100), rope.len());
    }

    #[test]
    fn test_replace() {
        let mut rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        rope.replace(6..11, "Universe");
        assert_eq!(
            rope.to_string(),
            "Hello\nUniverse\r\nThis is a test 中文\nRope"
        );

        rope.replace(0..5, "Hi");
        assert_eq!(
            rope.to_string(),
            "Hi\nUniverse\r\nThis is a test 中文\nRope"
        );

        rope.replace(rope.len() - 4..rope.len(), "String");
        assert_eq!(
            rope.to_string(),
            "Hi\nUniverse\r\nThis is a test 中文\nString"
        );

        // Test for not on a char boundary
        let mut rope = Rope::from("中文");
        rope.replace(0..1, "New");
        // autocorrect-disable
        assert_eq!(rope.to_string(), "New文");
        let mut rope = Rope::from("中文");
        rope.replace(0..2, "New");
        assert_eq!(rope.to_string(), "New文");
        let mut rope = Rope::from("中文");
        rope.replace(0..3, "New");
        assert_eq!(rope.to_string(), "New文");
        // autocorrect-enable
        let mut rope = Rope::from("中文");
        rope.replace(1..4, "New");
        assert_eq!(rope.to_string(), "New");
    }

    #[test]
    fn test_clip_offset() {
        let rope = Rope::from("Hello 中文🎉 test\nRope");
        // Inside multi-byte character '中' (3 bytes)
        assert_eq!(rope.clip_offset(5, Bias::Left), 5);
        assert_eq!(rope.clip_offset(7, Bias::Left), 6);
        assert_eq!(rope.clip_offset(7, Bias::Right), 9);
        assert_eq!(rope.clip_offset(9, Bias::Left), 9);

        // Inside multi-byte character '🎉' (4 bytes)
        assert_eq!(rope.clip_offset(13, Bias::Left), 12);
        assert_eq!(rope.clip_offset(13, Bias::Right), 16);
        assert_eq!(rope.clip_offset(16, Bias::Left), 16);

        // At character boundary
        assert_eq!(rope.clip_offset(5, Bias::Left), 5);
        assert_eq!(rope.clip_offset(5, Bias::Right), 5);

        // Out of bounds
        assert_eq!(rope.clip_offset(26, Bias::Left), 26);
        assert_eq!(rope.clip_offset(100, Bias::Left), 26);
    }

    #[test]
    fn test_grapheme_boundaries_match_unicode_segmentation() {
        use unicode_segmentation::UnicodeSegmentation as _;

        let text = "x".repeat(1500) + "🇸🇪🇸🇪🇸🇪" + "👨‍👩‍👧".repeat(200).as_str() + "e\u{301}\r\nend";
        let rope = Rope::from(text.as_str());
        let mut boundaries: Vec<usize> = text.grapheme_indices(true).map(|(ix, _)| ix).collect();
        boundaries.push(text.len());

        for pair in boundaries.windows(2) {
            assert_eq!(next_grapheme_boundary(&rope, pair[0]), pair[1]);
            assert_eq!(previous_grapheme_boundary(&rope, pair[1]), pair[0]);
            for inside in pair[0] + 1..pair[1] {
                assert_eq!(previous_grapheme_boundary(&rope, inside), pair[0]);
            }
        }
        assert_eq!(previous_grapheme_boundary(&rope, 0), 0);
        assert_eq!(next_grapheme_boundary(&rope, text.len()), text.len());
    }

    fn reference_previous_word_start(rope: &Rope, offset: usize) -> usize {
        use unicode_segmentation::UnicodeSegmentation;

        let offset = rope.offset_utf16_to_offset(rope.offset_to_offset_utf16(offset));
        let left_part = rope.slice(0..offset).to_string();
        UnicodeSegmentation::split_word_bound_indices(left_part.as_str())
            .rfind(|(_, s)| !s.trim_start().is_empty())
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn reference_next_word_end(rope: &Rope, offset: usize) -> usize {
        use unicode_segmentation::UnicodeSegmentation;

        let offset = rope.offset_utf16_to_offset(rope.offset_to_offset_utf16(offset));
        let right_part = rope.slice(offset..rope.len()).to_string();
        UnicodeSegmentation::split_word_bound_indices(right_part.as_str())
            .find(|(_, s)| !s.trim_start().is_empty())
            .map(|(i, s)| offset + i + s.len())
            .unwrap_or(rope.len())
    }

    #[test]
    fn test_word_boundaries_match_unicode_segmentation_across_edge_cases() {
        let cases = [
            "",
            "   \t\r\n  ",
            "\u{3000}\u{3000}\u{00A0}\u{202F}",
            "hello world",
            "don't 3.14159 1,000.50 foo_bar baz:qux",
            " \u{0301}  a  \u{0301}  b\n\u{0301}c\r\n\u{0301}d\t\u{0301}e\x0C\u{0301}f\x0Bg",
            "a\u{0301}'b 1\u{202F}000   \u{202F}123\u{202F}   \u{05D0}'\u{05D1} \u{05D0}\"\u{05D1}",
            "中文🎉 🇸🇪🇸🇪🇸 👨‍👩‍👧‍👦 e\u{0301} مرحبا عالم",
            "hello\n\u{3000}\u{3000}\u{3000}",
        ];

        for text in cases {
            let rope = Rope::from(text);
            for offset in 0..=text.len() + 2 {
                assert_eq!(
                    previous_word_start(&rope, offset),
                    reference_previous_word_start(&rope, offset),
                    "previous_word_start mismatch at offset {offset} for {text:?}"
                );
                assert_eq!(
                    next_word_end(&rope, offset),
                    reference_next_word_end(&rope, offset),
                    "next_word_end mismatch at offset {offset} for {text:?}"
                );
            }
        }
    }

    #[test]
    fn test_word_boundaries_match_across_chunk_boundaries_and_long_runs() {
        // Build a multi-chunk rope (> 8 KB) whose chunks split long words,
        // long whitespace runs, punctuation chains without spaces, combining
        // marks, ZWJ emoji, and odd/even Regional Indicator runs.
        let mut text = String::new();
        text.push_str(&"a".repeat(1500));
        text.push_str(" don't 1,000.50 ");
        text.push_str(&" ".repeat(1500));
        text.push_str("\u{0301}  tail ");
        text.push_str(&"w1,w2.w3:w4'".repeat(120));
        text.push_str(" x");
        text.push_str(&"🇸🇪".repeat(200));
        text.push('🇸');
        text.push_str(" ");
        text.push_str(&"👨‍👩‍👧‍👦".repeat(120));
        text.push_str(&"\u{3000}".repeat(400));
        text.push_str("1\u{202F}000\r\nfinal");

        let rope = Rope::from(text.as_str());
        // Verify every byte offset around chunk boundaries and sampled offsets
        // across the whole rope.
        let mut offsets = Vec::new();
        let mut pos = 0;
        while pos < text.len() {
            let (chunk, chunk_start) = rope.chunk(pos);
            let chunk_end = chunk_start + chunk.len();
            for delta in 0..=48 {
                if chunk_start >= delta {
                    offsets.push(chunk_start - delta);
                }
                offsets.push((chunk_start + delta).min(text.len()));
                if chunk_end >= delta {
                    offsets.push(chunk_end - delta);
                }
                offsets.push((chunk_end + delta).min(text.len()));
            }
            pos = chunk_end;
        }
        // Also sample evenly across the entire rope.
        for offset in (0..=text.len()).step_by(19) {
            offsets.push(offset);
        }
        offsets.sort_unstable();
        offsets.dedup();

        for offset in offsets {
            assert_eq!(
                previous_word_start(&rope, offset),
                reference_previous_word_start(&rope, offset),
                "previous_word_start mismatch at offset {offset}"
            );
            assert_eq!(
                next_word_end(&rope, offset),
                reference_next_word_end(&rope, offset),
                "next_word_end mismatch at offset {offset}"
            );
        }
    }

    #[test]
    fn test_char_index_to_offset() {
        let rope = Rope::from("a 中文🎉 test\nRope");
        assert_eq!(rope.char_index_to_offset(0), 0);
        assert_eq!(rope.char_index_to_offset(1), 1);
        assert_eq!(rope.char_index_to_offset(3), "a 中".len());
        assert_eq!(rope.char_index_to_offset(5), "a 中文🎉".len());
        assert_eq!(rope.char_index_to_offset(6), "a 中文🎉 ".len());

        assert_eq!(rope.offset_to_char_index(0), 0);
        assert_eq!(rope.offset_to_char_index(1), 1);
        assert_eq!(rope.offset_to_char_index(3), 3);
        assert_eq!(rope.offset_to_char_index(4), 3);
        assert_eq!(rope.offset_to_char_index(5), 3);
        assert_eq!(rope.offset_to_char_index(6), 4);
        assert_eq!(rope.offset_to_char_index(10), 5);
    }
}
