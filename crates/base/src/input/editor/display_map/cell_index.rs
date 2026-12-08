//! Column geometry for long lines in a monospace font.
//!
//! A line of tens of thousands of characters used to be shaped (and walked glyph
//! by glyph while painting) in full every frame, although only a screen-wide window of it is ever
//! visible. When every character of a line advances by exactly one verified monospace cell, the
//! x position of any byte is `column * advance`, so only the visible window needs shaping. The
//! rest of the line is represented by measured, unshaped fragments.

use std::collections::HashMap;

use gpui::{Pixels, SharedString, px};

/// Lines at least this long are shaped one visible window at a time when eligible.
pub(crate) const WINDOWED_LINE_MIN_BYTES: usize = 2048;

/// Columns between byte-offset checkpoints of a non-ASCII line.
const CHECKPOINT_COLUMNS: usize = 64;

/// Tolerance when comparing a shaped glyph position with its expected cell position.
const CELL_EPSILON: f32 = 0.01;

/// Whether characters of the editor font advance by exactly one cell, learned by shaping.
pub(crate) struct CellWidths {
    advance: Pixels,
    known: HashMap<char, bool>,
    /// Test-only: accept every candidate character without shaping it.
    #[cfg(test)]
    assume_candidates: bool,
}

impl CellWidths {
    /// Detect the cell advance of a monospace font.
    ///
    /// `glyph_starts` returns the x position of every glyph of a shaped string followed by the
    /// string's width. Returns `None` unless every printable ASCII character starts exactly one
    /// cell after the previous one (a proportional font, kerning, or a ligature that changes
    /// widths all disqualify the font).
    pub(crate) fn detect(mut glyph_starts: impl FnMut(&str) -> Vec<Pixels>) -> Option<Self> {
        let printable: String = (b' '..=b'~').map(char::from).collect();
        let starts = glyph_starts(&printable);
        let advance = *starts.get(1)?;
        if advance <= px(0.) || !starts_are_cells(&starts, printable.len(), advance) {
            return None;
        }
        // Repeated pairs catch kerning that only appears between specific neighbours.
        let pairs: String = printable.chars().flat_map(|c| [c, 'W', c, 'i']).collect();
        let pair_starts = glyph_starts(&pairs);
        if !starts_are_cells(&pair_starts, pairs.chars().count(), advance) {
            return None;
        }
        Some(Self {
            advance,
            known: HashMap::new(),
            #[cfg(test)]
            assume_candidates: false,
        })
    }

    /// Test-only: a font with a fixed cell `advance` (the GPUI test text system measures every
    /// glyph as zero wide, so detection cannot run there).
    #[cfg(test)]
    pub(crate) fn with_advance(advance: Pixels) -> Self {
        Self {
            advance,
            known: HashMap::new(),
            assume_candidates: true,
        }
    }

    /// Width of one cell.
    pub(crate) fn advance(&self) -> Pixels {
        self.advance
    }

    /// Whether `c` renders as exactly one cell wide glyph in this font.
    ///
    /// Printable ASCII was verified by [`Self::detect`]. Other characters are only considered
    /// within scripts that monospace fonts lay out on the grid, and each is verified once by
    /// shaping it repeatedly. Tabs, control and zero-width characters, combining marks, and wide
    /// or right-to-left scripts are never cells, which keeps their lines on the full-shaping path.
    pub(crate) fn is_cell(
        &mut self,
        c: char,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> bool {
        if matches!(c, ' '..='~') {
            return true;
        }
        if !is_cell_candidate(c) {
            return false;
        }
        #[cfg(test)]
        if self.assume_candidates {
            return true;
        }
        let advance = self.advance;
        *self.known.entry(c).or_insert_with(|| {
            let sample: String = [c, c, 'x', c].iter().collect();
            starts_are_cells(&glyph_starts(&sample), 4, advance)
        })
    }
}

/// Whether `starts` holds exactly `count` glyphs, one per cell, followed by the full width.
fn starts_are_cells(starts: &[Pixels], count: usize, advance: Pixels) -> bool {
    starts.len() == count + 1
        && starts.iter().enumerate().all(|(ix, start)| {
            (f32::from(*start) - f32::from(advance) * ix as f32).abs() <= CELL_EPSILON
        })
}

/// Whether shaped glyphs of `text` sit exactly on the cell grid of `advance`.
///
/// `glyphs` yields each glyph's byte index into `text` and its x, in paint order, and `width` is
/// the shaped width. A line is indexed with the regular editor face, but its window is shaped
/// with the highlighted runs, whose bold, italic, or fallback faces may advance differently.
/// Such a window does not line up with the cell-measured rest of the line, so it must not be
/// used. Glyphs out of byte order or not on a character boundary also fail the check.
pub(crate) fn glyphs_on_grid(
    text: &str,
    advance: Pixels,
    glyphs: impl IntoIterator<Item = (usize, Pixels)>,
    width: Pixels,
) -> bool {
    let on_cell = |x: Pixels, column: usize| {
        (f32::from(x) - f32::from(advance) * column as f32).abs() <= CELL_EPSILON
    };
    let mut chars = text.char_indices().enumerate().peekable();
    for (index, x) in glyphs {
        let column = loop {
            match chars.peek() {
                Some(&(_, (byte, _))) if byte < index => {
                    chars.next();
                }
                Some(&(column, (byte, _))) if byte == index => break column,
                _ => return false,
            }
        };
        if !on_cell(x, column) {
            return false;
        }
    }
    on_cell(width, text.chars().count())
}

/// Scripts that monospace programming fonts commonly draw one cell wide.
fn is_cell_candidate(c: char) -> bool {
    matches!(c,
        '\u{00A0}'..='\u{00AC}'
        | '\u{00AE}'..='\u{024F}'
        | '\u{0370}'..='\u{03FF}'
        | '\u{0400}'..='\u{04FF}'
        | '\u{1E00}'..='\u{1EFF}'
        | '\u{2010}'..='\u{2027}'
        | '\u{2030}'..='\u{205E}'
        | '\u{20A0}'..='\u{20C0}'
        | '\u{2190}'..='\u{21FF}'
        | '\u{2500}'..='\u{259F}')
}

/// Byte ↔ column ↔ x mapping of one line whose characters are all one cell wide.
pub(crate) struct CellIndex {
    text: SharedString,
    advance: Pixels,
    columns: usize,
    /// `None` for ASCII lines, where a column is a byte offset. Otherwise the byte offset of
    /// every [`CHECKPOINT_COLUMNS`]th column.
    checkpoints: Option<Vec<usize>>,
}

impl CellIndex {
    /// Index `text`, or return `None` when a character is not exactly one cell wide.
    pub(crate) fn build(
        text: SharedString,
        advance: Pixels,
        mut is_cell: impl FnMut(char) -> bool,
    ) -> Option<Self> {
        if text.is_ascii() {
            if !text.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
                return None;
            }
            return Some(Self {
                columns: text.len(),
                text,
                advance,
                checkpoints: None,
            });
        }
        let mut checkpoints = Vec::with_capacity(text.len() / CHECKPOINT_COLUMNS + 1);
        let mut columns = 0;
        for (byte, c) in text.char_indices() {
            if !is_cell(c) {
                return None;
            }
            if columns % CHECKPOINT_COLUMNS == 0 {
                checkpoints.push(byte);
            }
            columns += 1;
        }
        Some(Self {
            text,
            advance,
            columns,
            checkpoints: Some(checkpoints),
        })
    }

    /// The indexed line text.
    pub(crate) fn text(&self) -> &SharedString {
        &self.text
    }

    /// Number of cells in the line.
    pub(crate) fn columns(&self) -> usize {
        self.columns
    }

    /// Width of the whole line.
    pub(crate) fn width(&self) -> Pixels {
        self.x_for_column(self.columns)
    }

    /// Left edge of `column`.
    pub(crate) fn x_for_column(&self, column: usize) -> Pixels {
        self.advance * column as f32
    }

    /// Column of the first character starting at or after `byte` (the column count past the end).
    pub(crate) fn column_for_byte(&self, byte: usize) -> usize {
        let byte = byte.min(self.text.len());
        let Some(checkpoints) = &self.checkpoints else {
            return byte;
        };
        let slot = checkpoints.partition_point(|&start| start <= byte).max(1) - 1;
        let start = checkpoints[slot];
        slot * CHECKPOINT_COLUMNS
            + self.text[start..]
                .char_indices()
                .take_while(|(ix, _)| start + ix < byte)
                .count()
    }

    /// Byte offset where `column` starts, clamped to the line end.
    pub(crate) fn byte_for_column(&self, column: usize) -> usize {
        if column >= self.columns {
            return self.text.len();
        }
        let Some(checkpoints) = &self.checkpoints else {
            return column;
        };
        let start = checkpoints[column / CHECKPOINT_COLUMNS];
        self.text[start..]
            .char_indices()
            .nth(column % CHECKPOINT_COLUMNS)
            .map_or(self.text.len(), |(ix, _)| start + ix)
    }

    /// Left edge of the character containing `byte`.
    pub(crate) fn x_for_byte(&self, byte: usize) -> Pixels {
        self.x_for_column(self.column_for_byte(byte))
    }

    /// The character boundary closest to `x`.
    pub(crate) fn closest_byte_for_x(&self, x: Pixels) -> usize {
        let column = (f32::from(x) / f32::from(self.advance)).round().max(0.) as usize;
        self.byte_for_column(column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monospace_starts(advance: f32) -> impl FnMut(&str) -> Vec<Pixels> {
        move |text: &str| {
            let count = text.chars().count();
            (0..=count).map(|ix| px(advance * ix as f32)).collect()
        }
    }

    #[test]
    fn detects_a_monospace_font_and_rejects_proportional_ones() {
        assert!(CellWidths::detect(monospace_starts(7.5)).is_some());
        let proportional = |text: &str| {
            let mut x = px(0.);
            let mut starts = vec![x];
            for c in text.chars() {
                x += if c == 'W' { px(11.) } else { px(6.) };
                starts.push(x);
            }
            starts
        };
        assert!(CellWidths::detect(proportional).is_none());
    }

    #[test]
    fn verifies_non_ascii_cells_once_and_rejects_wide_or_combining_characters() {
        let mut starts = monospace_starts(8.);
        let mut cells = CellWidths::detect(&mut starts).unwrap();
        let calls = std::cell::Cell::new(0);
        let mut counting = |text: &str| {
            calls.set(calls.get() + 1);
            starts(text)
        };
        assert!(cells.is_cell('č', &mut counting));
        assert!(cells.is_cell('č', &mut counting));
        assert_eq!(calls.get(), 1, "a verified character is cached");
        assert!(!cells.is_cell('\t', &mut counting));
        assert!(!cells.is_cell('\u{0301}', &mut counting), "combining mark");
        assert!(!cells.is_cell('漢', &mut counting), "wide script");
        assert!(!cells.is_cell('\u{00AD}', &mut counting), "soft hyphen");

        let mut fallback = |text: &str| {
            // A glyph from a fallback font that is wider than a cell.
            let count = text.chars().count();
            (0..=count).map(|ix| px(12. * ix as f32)).collect()
        };
        assert!(!cells.is_cell('Ω', &mut fallback));
    }

    #[test]
    fn shaped_windows_must_sit_on_the_cell_grid() {
        let on_grid = |text: &str| {
            text.char_indices()
                .enumerate()
                .map(|(column, (byte, _))| (byte, px(8. * column as f32)))
                .collect::<Vec<_>>()
        };
        let text = "SELECT čaj FROM t";
        let columns = text.chars().count() as f32;
        assert!(glyphs_on_grid(
            text,
            px(8.),
            on_grid(text),
            px(8. * columns)
        ));

        // A bold face one tenth of a pixel wider drifts off the grid.
        let wider: Vec<_> = text
            .char_indices()
            .enumerate()
            .map(|(column, (byte, _))| (byte, px(8.1 * column as f32)))
            .collect();
        assert!(!glyphs_on_grid(text, px(8.), wider, px(8.1 * columns)));
        // Right glyph positions but a different total width.
        assert!(!glyphs_on_grid(
            text,
            px(8.),
            on_grid(text),
            px(8. * columns + 2.)
        ));
        // Glyphs out of byte order, or inside a multi-byte character.
        let mut reversed = on_grid(text);
        reversed.swap(0, 1);
        assert!(!glyphs_on_grid(text, px(8.), reversed, px(8. * columns)));
        assert!(!glyphs_on_grid("č", px(8.), [(1, px(0.))], px(8.)));
    }

    #[test]
    fn ascii_lines_map_columns_to_bytes_directly() {
        let index = CellIndex::build("abc def".into(), px(10.), |_| true).unwrap();
        assert_eq!(index.columns(), 7);
        assert_eq!(index.width(), px(70.));
        assert_eq!(index.x_for_byte(3), px(30.));
        assert_eq!(index.byte_for_column(4), 4);
        assert_eq!(index.closest_byte_for_x(px(44.)), 4);
        assert_eq!(index.closest_byte_for_x(px(46.)), 5);
        assert_eq!(index.closest_byte_for_x(px(1000.)), 7);
        assert!(CellIndex::build("a\tb".into(), px(10.), |_| true).is_none());
    }

    #[test]
    fn non_ascii_lines_round_trip_through_checkpoints() {
        let text: String = "žluťoučký kůň úpěl ďábelské ódy "
            .chars()
            .cycle()
            .take(1000)
            .collect();
        let index = CellIndex::build(text.clone().into(), px(8.), |_| true).unwrap();
        assert_eq!(index.columns(), 1000);
        for (column, (byte, _)) in text.char_indices().enumerate() {
            assert_eq!(index.byte_for_column(column), byte);
            assert_eq!(index.column_for_byte(byte), column);
            assert_eq!(index.x_for_byte(byte), px(8. * column as f32));
        }
        assert_eq!(index.byte_for_column(1000), text.len());
        assert_eq!(index.column_for_byte(text.len()), 1000);
        assert!(CellIndex::build("a\u{0301}".into(), px(8.), |c| c != '\u{0301}').is_none());
    }
}
