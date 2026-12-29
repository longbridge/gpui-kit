//! Wrapping lines with tabs and non-ASCII text by summing per-character widths.
//!
//! In a monospace font the width of a line is the sum of the advances of its characters, so a
//! line made only of characters that never combine with a neighbor can be measured without
//! shaping every prefix of it. New characters are shaped once, many to a shaping call, and each
//! distinct line is compared with the shaper once, so a wrong sum is caught before a break could
//! move. A long line is compared in pieces, so an edit shapes only the pieces it changes. Lines
//! of printable ASCII and tabs share one such comparison, because their widths come from the
//! checked monospace table.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};

use gpui::{Pixels, px};
use rustc_hash::FxHashMap;

use super::monospace::{MonospaceWidths, TABLE_CHARS, is_printable_ascii};
use crate::input::tab_stops::{certain_tab_stop, next_tab_stop};

#[cfg(test)]
mod tests;

/// Capacity, in entries, above which a wrap pass releases the line buffers.
const MAX_RETAINED_ENTRIES: usize = 64 * 1024;

/// Checked lines and pieces remembered before the record is cleared.
const MAX_CHECKED_TEXTS: usize = 1 << 20;

/// Longest line, in bytes, that is compared with the shaper as a whole first. One shaping call is
/// the cheapest way to check a new line, but an edit in a longer line would shape much of it for
/// nothing, and the shaper's rounding grows with the number of characters.
const MAX_WHOLE_LINE_BYTES: usize = 1024;

/// Longest piece of a line, in bytes, that is compared with the shaper at once otherwise. A line
/// up to this long is one piece. With the fonts tried on Linux, a piece of this length stayed
/// within `LINE_TOLERANCE_RATIO`; a line of 1,000 digits did not.
const MAX_PIECE_BYTES: usize = 384;

/// Shortest piece of a long line, in bytes, except the last, so that no text makes very many.
const MIN_PIECE_BYTES: usize = 128;

/// Past `MIN_PIECE_BYTES`, a piece ends after one character in about this many. A power of two.
const PIECE_CHARS: u64 = 128;

/// Text to each side of a tab, in bytes, that is shaped to see that tabs end where the sums say.
const TAB_CHECK_BYTES: usize = 16;

/// How far a character's eight-fold run may differ from eight times its single advance, in pixels.
const ADVANCE_TOLERANCE: f64 = 0.01;

/// Copies of a new character shaped in a row to measure it.
const RUN_CHARS: usize = 8;

/// New characters measured by one shaping call. Glyph positions are `f32`, so a longer batch
/// would round the positions near its end by more than `ADVANCE_TOLERANCE` allows.
const BATCH_CHARS: usize = 16;

/// Largest difference, in pixels, between a summed and a shaped line width that passes the check.
const LINE_TOLERANCE: f32 = 0.01;

/// Share of a line's width that the check also allows, for long lines. The shaper adds glyph
/// positions in `f32`, whose rounding grows with the width: at about 1000 px it passes
/// `LINE_TOLERANCE`. This share keeps the allowance near a few `f32` steps, so it absorbs that
/// rounding in a piece of `MAX_PIECE_BYTES` and stays far below one column.
const LINE_TOLERANCE_RATIO: f32 = 1e-5;

/// Advances of single characters in one font, and the text already checked against the shaper.
#[derive(Default)]
pub(super) struct CharWidths {
    /// Advance of one printable ASCII character, set from the monospace table.
    ascii: Option<f64>,
    /// Advance of each other eligible character. `None` marks a character that failed the check.
    others: FxHashMap<char, Option<f64>>,
    checks: TextChecks,
    /// Whether a text with a tab has matched the shaper, so that the two end a tab on the same
    /// stop.
    tabs_match: bool,
    /// Result of the one check that covers every line of printable ASCII and tabs. `None` until
    /// the first such line.
    ascii_tabs_check: Option<bool>,
    /// `prefix[i]` is the summed advance of the characters before byte `i`, tabs counted as 0.
    prefix: Vec<f64>,
    /// Byte offsets of the tabs in the line, in order.
    tabs: Vec<usize>,
    /// Characters of the line that have no entry in `others` yet.
    unmeasured: Vec<char>,
}

impl CharWidths {
    /// Forget everything. Call when the font, the font size, or the tab size changes.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Drop the line buffers when a very long line has grown them past the retained limit.
    pub(super) fn release_excess(&mut self) {
        if self.prefix.capacity() > MAX_RETAINED_ENTRIES {
            self.prefix = Vec::new();
        }
        if self.tabs.capacity() > MAX_RETAINED_ENTRIES {
            self.tabs = Vec::new();
        }
        if self.unmeasured.capacity() > MAX_RETAINED_ENTRIES {
            self.unmeasured = Vec::new();
        }
    }

    /// Widths for `line`, or `None` when the line must be shaped.
    ///
    /// `shaped` returns the shaped width of a string after tab expansion. `glyph_starts` returns
    /// the x position of each glyph of a string, followed by the width of the string.
    pub(super) fn line_widths(
        &mut self,
        line: &str,
        monospace: &MonospaceWidths,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> Option<LineWidths<'_>> {
        if line.is_empty()
            || (tab_stop <= px(0.) && line.contains('\t'))
            || is_printable_ascii(line)
        {
            return None;
        }
        if self.ascii.is_none() {
            let table = monospace.width(TABLE_CHARS)?;
            self.ascii = Some(f64::from(f32::from(table)) / TABLE_CHARS as f64);
        }
        let ascii_and_tabs = self.fill_prefix(line, shaped, glyph_starts)?;
        let difference = if ascii_and_tabs {
            self.passes_ascii_tabs_check(line, tab_stop, shaped)
                .then_some(0.0)
        } else {
            self.line_difference(line, tab_stop, shaped, glyph_starts)
        }?;
        Some(LineWidths {
            difference: f64::from(difference),
            ..self.view(tab_stop)
        })
    }

    /// Fill `prefix` and `tabs` for `line`, measuring characters not seen before.
    ///
    /// Returns whether the line is only printable ASCII and tabs, or `None` when the line holds a
    /// character that must be shaped.
    fn fill_prefix(
        &mut self,
        line: &str,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> Option<bool> {
        match self.sum_known(line) {
            Summed::Done { ascii_and_tabs } => return Some(ascii_and_tabs),
            Summed::Ineligible => return None,
            Summed::Unmeasured => {}
        }
        self.measure_new(shaped, glyph_starts);
        match self.sum_known(line) {
            Summed::Done { ascii_and_tabs } => Some(ascii_and_tabs),
            Summed::Ineligible | Summed::Unmeasured => None,
        }
    }

    /// Fill `prefix` and `tabs` from the advances already known.
    ///
    /// When the line has characters with no advance yet, they are left in `unmeasured` and the
    /// buffers are not usable.
    fn sum_known(&mut self, line: &str) -> Summed {
        let Some(ascii) = self.ascii else {
            return Summed::Ineligible;
        };
        self.prefix.clear();
        self.tabs.clear();
        self.unmeasured.clear();
        self.prefix.push(0.0);
        let mut sum = 0.0;
        let mut ascii_and_tabs = true;
        for (offset, c) in line.char_indices() {
            if matches!(c, ' '..='~') {
                sum += ascii;
                self.prefix.push(sum);
                continue;
            }
            if c == '\t' {
                self.tabs.push(offset);
            } else if is_fast_char(c) {
                ascii_and_tabs = false;
                match self.others.get(&c) {
                    Some(Some(advance)) => sum += advance,
                    Some(None) => return Summed::Ineligible,
                    None => self.unmeasured.push(c),
                }
            } else {
                return Summed::Ineligible;
            }
            if self.unmeasured.is_empty() {
                for _ in 0..c.len_utf8() {
                    self.prefix.push(sum);
                }
            }
        }
        if self.unmeasured.is_empty() {
            Summed::Done { ascii_and_tabs }
        } else {
            Summed::Unmeasured
        }
    }

    /// Measure the characters in `unmeasured`, several to a shaping call.
    fn measure_new(
        &mut self,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) {
        let mut new = std::mem::take(&mut self.unmeasured);
        new.sort_unstable();
        new.dedup();
        for batch in new.chunks(BATCH_CHARS) {
            if !self.measure_batch(batch, glyph_starts) {
                for &c in batch {
                    self.measure_alone(c, shaped);
                }
            }
        }
        new.clear();
        self.unmeasured = new;
    }

    /// Measure every character of `batch` with one shaping call.
    ///
    /// The shaped text is a run of each character, with a space between runs. The last glyph of a
    /// run stands next to a space or the end of the text, so its advance is the advance of the
    /// character on its own. A character whose run is not `RUN_CHARS` times that advance changes
    /// width next to itself and is rejected.
    ///
    /// Returns false, having recorded nothing, when the shaper did not return one glyph per
    /// character, because the glyphs cannot be matched to characters then.
    fn measure_batch(
        &mut self,
        batch: &[char],
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> bool {
        let stride = RUN_CHARS + 1;
        let mut text = String::with_capacity(batch.len() * stride * 3);
        for (i, &c) in batch.iter().enumerate() {
            if i > 0 {
                text.push(' ');
            }
            text.extend(std::iter::repeat_n(c, RUN_CHARS));
        }
        let starts = glyph_starts(&text);
        let in_order = starts.windows(2).all(|pair| pair[0] <= pair[1]);
        if starts.len() != batch.len() * stride || !in_order {
            return false;
        }
        let at = |glyph: usize| f64::from(f32::from(starts[glyph]));
        for (i, &c) in batch.iter().enumerate() {
            let first = i * stride;
            let one = at(first + RUN_CHARS) - at(first + RUN_CHARS - 1);
            let run = at(first + RUN_CHARS) - at(first);
            self.record(c, one, run);
        }
        true
    }

    /// Measure `c` with two shaping calls, on its own and as a run.
    fn measure_alone(&mut self, c: char, shaped: &mut impl FnMut(&str) -> Pixels) {
        let mut text = c.to_string();
        let one = f64::from(f32::from(shaped(&text)));
        text.extend(std::iter::repeat_n(c, RUN_CHARS - 1));
        let run = f64::from(f32::from(shaped(&text)));
        self.record(c, one, run);
    }

    /// Record the advance of `c` from its width alone and as a run of `RUN_CHARS`.
    fn record(&mut self, c: char, one: f64, run: f64) {
        let count = RUN_CHARS as f64;
        let passed = one > 0.0 && (run - count * one).abs() <= ADVANCE_TOLERANCE;
        self.others.insert(c, passed.then_some(run / count));
    }

    /// Whether lines of printable ASCII and tabs are measured correctly.
    ///
    /// Their widths come from the monospace table, which is already checked against the shaper,
    /// and from tab stop arithmetic. Only the arithmetic is new, so the first such line is
    /// compared with the shaper and its result stands for the rest.
    ///
    /// That holds only while this arithmetic and the shaped path's tab expansion end every tab
    /// on the same stop, which both get from [`next_tab_stop`]. A change to either must keep
    /// them on that one function, or later lines can measure a stop off without a check
    /// catching it.
    fn passes_ascii_tabs_check(
        &mut self,
        line: &str,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> bool {
        if let Some(passed) = self.ascii_tabs_check {
            return passed;
        }
        let passed = pieces(line).all(|piece| self.matches_shaper(line, piece, tab_stop, shaped));
        self.ascii_tabs_check = Some(passed);
        passed
    }

    /// The largest difference between the summed and the shaped widths of the compared parts of
    /// `line`, or `None` when one of them does not match. Each distinct line, or each distinct
    /// piece of a long line, is shaped once. The result does not depend on the wrap width.
    ///
    /// A line that differs as a whole may do so by the shaper's rounding alone. Its pieces tell,
    /// unless it has tabs, because rounding can also move a tab to another stop.
    fn line_difference(
        &mut self,
        line: &str,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> Option<f32> {
        let key = TextChecks::key(line, true);
        if let Some(difference) = self.checks.result(key) {
            return difference;
        }
        let compare_whole = line.len() <= MAX_WHOLE_LINE_BYTES;
        let compare_pieces =
            line.len() > MAX_PIECE_BYTES && (!compare_whole || self.tabs.is_empty());
        let mut difference = None;
        if compare_whole {
            difference = self.difference(line, 0..line.len(), tab_stop, shaped);
        }
        if difference.is_none() && compare_pieces {
            let mut known = FxHashMap::default();
            difference = largest(pieces(line).map(|piece| {
                let key = TextChecks::key(&line[piece.clone()], false);
                if let Some(difference) = self.checks.result(key) {
                    return difference;
                }
                let difference =
                    self.piece_difference(line, piece, &mut known, tab_stop, shaped, glyph_starts);
                self.checks.record(key, difference);
                difference
            }));
        }
        self.checks.record(key, difference);
        difference
    }

    /// The largest difference between the summed and the shaped widths in `line[piece]`, a piece of
    /// a longer line, or `None` when they do not match.
    ///
    /// A tab ends at the next stop, so it can take up a difference in the text before it, and
    /// whether it does depends on where that text starts. The text between tabs is therefore
    /// compared on its own. Printable ASCII there needs no comparison, because its widths come
    /// from the checked monospace table. The stops are the same arithmetic for every text, so
    /// they are compared, near the first tab of a piece, only until one has matched.
    ///
    /// `known` has the difference of each text between tabs that was compared in this line
    /// before. A table often repeats a word.
    fn piece_difference<'a>(
        &mut self,
        line: &'a str,
        piece: Range<usize>,
        known: &mut FxHashMap<&'a str, f32>,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> Option<f32> {
        let text = &line[piece.clone()];
        let Some(tab) = text.find('\t') else {
            return self.difference(line, piece, tab_stop, shaped);
        };
        if !self.tabs_match {
            let start = text.floor_char_boundary(tab.saturating_sub(TAB_CHECK_BYTES));
            let end = text.floor_char_boundary(tab + TAB_CHECK_BYTES);
            let end = text[..end].rfind('\t').map_or(end, |last| last + 1);
            let range = piece.start + start..piece.start + end;
            self.tabs_match = self.matches_shaper(line, range, tab_stop, shaped);
            if !self.tabs_match {
                return None;
            }
        }
        let mut start = piece.start;
        let mut known_difference = 0.0_f32;
        let mut new = Vec::new();
        for run in text.split('\t') {
            let range = start..start + run.len();
            start = range.end + 1;
            if is_printable_ascii(run) {
                continue;
            }
            match known.get(run) {
                Some(&difference) => known_difference = known_difference.max(difference),
                None => new.push(range),
            }
        }
        let differences = self.differences(line, &new, tab_stop, shaped, glyph_starts);
        let mut new = new.into_iter().zip(differences);
        new.try_fold(known_difference, |largest, (run, difference)| {
            known.insert(&line[run], difference?);
            Some(largest.max(difference?))
        })
    }

    /// The difference between the summed and the shaped width of each of `runs`, ranges of `line`
    /// without a tab, or `None` for one that does not match.
    ///
    /// One shaping call has them all, with a space between two. Each is still compared on its own,
    /// by where its glyphs start and end: a wider one could make up for a narrower one in the sum
    /// of all, but not in the row, where a tab is between them.
    fn differences(
        &self,
        line: &str,
        runs: &[Range<usize>],
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> Vec<Option<f32>> {
        if runs.len() > 1 {
            let texts: Vec<&str> = runs.iter().map(|run| &line[run.clone()]).collect();
            let text = texts.join(" ");
            let starts = glyph_starts(&text);
            let in_order = starts.windows(2).all(|pair| pair[0] <= pair[1]);
            // Otherwise the glyphs cannot be matched to characters.
            if starts.len() == text.chars().count() + 1 && in_order {
                let mut first = 0;
                let compared = runs.iter().zip(texts).map(|(run, text)| {
                    let end = first + text.chars().count();
                    let actual = starts[end] - starts[first];
                    first = end + 1;
                    let summed = self.prefix[run.end] - self.prefix[run.start];
                    matching_difference(summed as f32, f32::from(actual))
                });
                return compared.collect();
            }
        }
        let alone = |run: &Range<usize>| self.difference(line, run.clone(), tab_stop, shaped);
        runs.iter().map(alone).collect()
    }

    /// Whether the summed width of `line[range]` equals its shaped width. The prefix sums of
    /// `line` are filled.
    fn matches_shaper(
        &self,
        line: &str,
        range: Range<usize>,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> bool {
        self.difference(line, range, tab_stop, shaped).is_some()
    }

    /// The difference between the summed and the shaped width of `line[range]`, or `None` when it
    /// is more than the tolerance.
    fn difference(
        &self,
        line: &str,
        range: Range<usize>,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> Option<f32> {
        let summed = f32::from(self.view(tab_stop).width(range.clone()));
        matching_difference(summed, f32::from(shaped(&line[range])))
    }

    /// How many lines and pieces matched the shaper, and how many did not.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn checked_texts(&self) -> (usize, usize) {
        let results = self.checks.results.values();
        let passed = results.filter(|difference| difference.is_some()).count();
        (passed, self.checks.results.len() - passed)
    }

    fn view(&self, tab_stop: Pixels) -> LineWidths<'_> {
        LineWidths {
            prefix: &self.prefix,
            tabs: &self.tabs,
            tab_stop: f64::from(f32::from(tab_stop)),
            difference: 0.0,
        }
    }
}

/// What `CharWidths::sum_known` found in a line.
enum Summed {
    /// Every character has an advance, and the buffers are filled.
    Done { ascii_and_tabs: bool },
    /// The line holds a character that must be shaped.
    Ineligible,
    /// The line holds eligible characters that are not measured yet.
    Unmeasured,
}

/// The difference between a summed and a shaped width, or `None` when it is more than the tolerance.
fn matching_difference(summed: f32, actual: f32) -> Option<f32> {
    let difference = (summed - actual).abs();
    (difference <= LINE_TOLERANCE.max(actual * LINE_TOLERANCE_RATIO)).then_some(difference)
}

/// The largest of `differences`, or `None` when one of them is `None`.
fn largest(mut differences: impl Iterator<Item = Option<f32>>) -> Option<f32> {
    differences.try_fold(0.0, |largest: f32, difference| {
        Some(largest.max(difference?))
    })
}

/// Widths of the substrings of one line.
pub(super) struct LineWidths<'a> {
    prefix: &'a [f64],
    tabs: &'a [usize],
    tab_stop: f64,
    /// Largest difference from the shaper found in the compared parts of the line.
    difference: f64,
}

impl LineWidths<'_> {
    /// Width of `line[range]` measured as a string of its own, so tab stops count from `range.start`.
    pub(super) fn width(&self, range: Range<usize>) -> Pixels {
        let (Ok(x) | Err(x)) = self.sum(range, |x, _, _| Ok(next_tab_stop(x, self.tab_stop)));
        px(x as f32)
    }

    /// Width of the line with each tab counted as 0, which is known without a look at the tabs.
    pub(super) fn width_without_tabs(&self) -> Pixels {
        px(self.prefix.last().map_or(0.0, |&width| width as f32))
    }

    /// Width of `line[range]` as [`width`](Self::width) gives it, to compare with `available`, or
    /// `None` when it must be shaped.
    ///
    /// A tab ends a whole stop further when the text before it reaches the distance at which
    /// [`next_tab_stop`] counts it as on a stop. Very close to that distance, the shaper's
    /// rounding decides, which depends on the text from the start of the row. Behind `available`
    /// it does not matter, and the width up to there is enough.
    pub(super) fn width_in_row(&self, range: Range<usize>, available: Pixels) -> Option<Pixels> {
        let sum = self.sum(range, |x, bytes, width| {
            let error = self.largest_error(x, bytes, width);
            certain_tab_stop(x, error, self.tab_stop).ok_or(x - error)
        });
        match sum {
            Ok(x) => Some(px(x as f32)),
            Err(least) => Some(px(least as f32)).filter(|&least| least > available),
        }
    }

    /// Sum up `line[range]`. `tab_end` gets the x position of each tab, and the bytes and the width
    /// of the text before it, and returns where the tab ends. An error of it ends the sum.
    fn sum(
        &self,
        range: Range<usize>,
        tab_end: impl Fn(f64, usize, f64) -> Result<f64, f64>,
    ) -> Result<f64, f64> {
        let first = self.tabs.partition_point(|&tab| tab < range.start);
        let last = self.tabs.partition_point(|&tab| tab < range.end);
        let mut x = 0.0;
        let mut pos = range.start;
        for &tab in &self.tabs[first..last] {
            let width = self.prefix[tab] - self.prefix[pos];
            x = tab_end(x + width, tab - pos, width)?;
            pos = tab + 1;
        }
        Ok(x + (self.prefix[range.end] - self.prefix[pos]))
    }

    /// The most by which the shaped position in a row can differ from the summed `x`, behind a tab
    /// and then a text of `bytes` and `width`.
    fn largest_error(&self, x: f64, bytes: usize, width: f64) -> f64 {
        // The text can be in several compared pieces, the first and the last of any length.
        let pieces = (bytes / MIN_PIECE_BYTES + 2) as f64;
        let in_pieces = pieces * self.difference + width * f64::from(LINE_TOLERANCE_RATIO);
        // The shaper adds each advance to an `f32` position in the row.
        let rounding = bytes as f64 * x * f64::from(f32::EPSILON);
        in_pieces + rounding
    }
}

/// The byte ranges of `line` to compare with the shaper, which together cover it.
///
/// Most pieces end where the characters just before say so, wherever that is in the line, so in
/// typical text the pieces are soon the same again behind an edit. A piece that reaches
/// `MAX_PIECE_BYTES` ends by its length, so in a text where all do, an edit moves every later end.
/// Each piece also holds the first character of the next one, so every pair of
/// neighbors is shaped together in some piece. A piece ends behind a tab instead when one is near,
/// where nothing has to be shared and no text between tabs is shaped in two parts.
fn pieces(line: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        if start >= line.len() {
            return None;
        }
        let end = piece_end(line, start);
        let overlap = if line[..end].ends_with('\t') {
            0
        } else {
            line[end..].chars().next().map_or(0, char::len_utf8)
        };
        let piece = start..end + overlap;
        start = end;
        Some(piece)
    })
}

/// End of the piece of `line` that starts at `start`.
fn piece_end(line: &str, start: usize) -> usize {
    let rest = &line[start..];
    if line.len() <= MAX_PIECE_BYTES {
        return line.len();
    }
    // Shifting drops a character from the hash after 16 more, so the hash is of the last 16.
    // They are at most 64 bytes, so the text before those in the shortest piece does not count.
    let mut skip = (MIN_PIECE_BYTES - 64).min(rest.len());
    while !rest.is_char_boundary(skip) {
        skip -= 1;
    }
    let mut hash = 0_u64;
    for (offset, c) in rest[skip..].char_indices() {
        let end = skip + offset + c.len_utf8();
        if end > MAX_PIECE_BYTES {
            let end = skip + offset;
            let tab = rest[..end]
                .rfind('\t')
                .filter(|&tab| tab >= MIN_PIECE_BYTES);
            return start + tab.map_or(end, |tab| tab + 1);
        }
        hash = (hash << 4).wrapping_add(u64::from(c).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        if end >= MIN_PIECE_BYTES && hash >> (64 - PIECE_CHARS.ilog2()) == 0 {
            let mut left = rest.bytes().take(MAX_PIECE_BYTES).skip(end - 1);
            return start + end + left.position(|byte| byte == b'\t').unwrap_or(0);
        }
    }
    line.len()
}

/// Lines, and pieces of long lines, already compared with the shaper, keyed by a hash of their
/// text.
#[derive(Default)]
struct TextChecks {
    /// Difference between the summed and the shaped width, or `None` when the two do not match.
    results: HashMap<u64, Option<f32>>,
}

impl TextChecks {
    /// Key of a line, or of a piece of one. The same text is not compared the same way as each.
    fn key(text: &str, whole_line: bool) -> u64 {
        let mut hasher = DefaultHasher::new();
        (text, whole_line).hash(&mut hasher);
        hasher.finish()
    }

    /// Result for the text hashed to `key`, or `None` when it was not compared yet.
    fn result(&self, key: u64) -> Option<Option<f32>> {
        self.results.get(&key).copied()
    }

    fn record(&mut self, key: u64, difference: Option<f32>) {
        if self.results.len() >= MAX_CHECKED_TEXTS {
            self.results.clear();
        }
        self.results.insert(key, difference);
    }
}

/// Whether `c` is one grapheme cluster on its own that never combines with a neighbor.
///
/// A line made only of these characters is wrapped by summed widths. Everything else, such as
/// emoji, combining marks, and joining scripts, stays on the shaped path.
pub(super) fn is_fast_char(c: char) -> bool {
    matches!(
        c,
        '\u{0020}'..='\u{007E}'
            | '\u{0009}'
            | '\u{00A1}'..='\u{00AC}'
            | '\u{00AE}'..='\u{00FF}'
            | '\u{0100}'..='\u{017F}'
            | '\u{0391}'..='\u{03A1}'
            | '\u{03A3}'..='\u{03C9}'
            | '\u{0401}'
            | '\u{0410}'..='\u{044F}'
            | '\u{0451}'
            | '\u{2010}'..='\u{2027}'
            | '\u{2030}'..='\u{203A}'
            // Arrows, math operators, key symbols (⌘ ⌥ ⌃ ⏎), and box drawing
            // and geometric shapes, without the characters drawn as emoji by default
            // (⌚ ⌛ ⏩-⏳ ⏸-⏺ ◽ ◾). Notes and changelogs use them often, and a line with
            // one of them was shaped prefix by prefix again at every new wrap width.
            | '\u{2190}'..='\u{22FF}'
            | '\u{2300}'..='\u{2319}'
            | '\u{231C}'..='\u{23E8}'
            | '\u{23F4}'..='\u{23F7}'
            | '\u{23FB}'..='\u{23FF}'
            | '\u{2500}'..='\u{25FC}'
            | '\u{25FF}'
            | '\u{3000}'..='\u{3029}'
            | '\u{3030}'..='\u{303F}'
            | '\u{3041}'..='\u{3096}'
            | '\u{30A1}'..='\u{30FA}'
            | '\u{30FC}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7A3}'
            | '\u{FF01}'..='\u{FF60}'
            | '\u{FFE0}'..='\u{FFE6}'
    )
}
