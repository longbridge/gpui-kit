//! Per-editor cache of [`CellIndex`]es for long visible lines.
//!
//! Building an index walks the whole line once, so it is kept across frames and edits. After an
//! edit a cached line is reused when its text still matches (a memcmp), which keeps typing in a
//! file of very long lines from re-indexing every visible line on each keystroke.

use std::{collections::HashMap, ops::Range, rc::Rc};

use gpui::{Font, Pixels, ShapedLine, SharedString, TextRun, Window, px};
use ropey::RopeSlice;

use crate::input::display_map::{CellIndex, CellWidths, glyphs_on_grid};

/// Cached line text above this many bytes is trimmed to the lines used in the latest frame.
///
/// Each cached line keeps a copy of its text (plus one `usize` per 64 columns for non-ASCII
/// lines), so this bounds the cache to a few MB per editor beyond the lines on screen. A
/// viewport of 60 rows of 69 KB each is ~4 MB, which always fits.
const MAX_CACHED_BYTES: usize = 8 * 1024 * 1024;

/// Columns shaped on either side of the viewport, so short scrolls stay within the window.
const WINDOW_MARGIN_COLUMNS: usize = 128;

/// Window edges snap to multiples of this many columns, so the shaped text (and GPUI's line
/// layout cache entry) stays identical while scrolling within a band.
const WINDOW_QUANTUM_COLUMNS: usize = 256;

struct Entry {
    text: SharedString,
    index: Option<Rc<CellIndex>>,
    revision: u64,
    frame: u64,
}

/// Cell geometry of the editor font plus indexed long lines.
#[derive(Default)]
pub(crate) struct LongLineCache {
    font: Option<(Font, u32)>,
    /// `None` until detected; `Some(None)` when the font is not monospace.
    cells: Option<Option<CellWidths>>,
    lines: HashMap<usize, Entry>,
    cached_bytes: usize,
    frame: u64,
    /// Test-only: a fixed cell advance used instead of detecting the font.
    #[cfg(test)]
    pub(crate) forced_advance: Option<Pixels>,
    /// Test-only: accept shaped windows without checking their glyphs against the cell grid
    /// (the GPUI test text system measures every glyph as zero wide).
    #[cfg(test)]
    pub(crate) trust_shaped_windows: bool,
}

impl LongLineCache {
    /// Start a frame: reset on font changes and trim memory to the previous frame's lines.
    pub(crate) fn begin_frame(&mut self, font: &Font, font_size: Pixels) {
        let key = (font.clone(), f32::from(font_size).to_bits());
        if self.font.as_ref() != Some(&key) {
            *self = Self {
                font: Some(key),
                #[cfg(test)]
                forced_advance: self.forced_advance,
                #[cfg(test)]
                trust_shaped_windows: self.trust_shaped_windows,
                ..Self::default()
            };
        }
        if self.cached_bytes > MAX_CACHED_BYTES {
            let previous = self.frame;
            self.lines.retain(|_, entry| entry.frame == previous);
            self.cached_bytes = self.lines.values().map(|entry| entry.text.len()).sum();
        }
        self.frame += 1;
    }

    /// The cell advance of the editor font, or `None` when it is not monospace.
    pub(crate) fn advance(&mut self, window: &Window) -> Option<Pixels> {
        self.cell_widths(window).map(|cells| cells.advance())
    }

    /// The cell index of `buffer_line`, or `None` when the line is not one cell per character.
    pub(crate) fn index(
        &mut self,
        buffer_line: usize,
        line: RopeSlice<'_>,
        revision: u64,
        window: &Window,
    ) -> Option<Rc<CellIndex>> {
        let frame = self.frame;
        if let Some(entry) = self.lines.get_mut(&buffer_line)
            && (entry.revision == revision || line == entry.text.as_ref())
        {
            entry.revision = revision;
            entry.frame = frame;
            return entry.index.clone();
        }

        let (font, font_size) = self.font.clone()?;
        let font_size = Pixels::from(f32::from_bits(font_size));
        let mut glyph_starts = glyph_starts(window, font, font_size);
        let cells = self.cell_widths(window)?;
        let advance = cells.advance();
        let text: SharedString = line.to_string().into();
        let index = CellIndex::build(text.clone(), advance, |c| {
            cells.is_cell(c, &mut glyph_starts)
        })
        .map(Rc::new);

        self.cached_bytes += text.len();
        if let Some(old) = self.lines.insert(
            buffer_line,
            Entry {
                text,
                index: index.clone(),
                revision,
                frame,
            },
        ) {
            self.cached_bytes = self.cached_bytes.saturating_sub(old.text.len());
        }
        index
    }

    /// Whether the shaped window `range` of an indexed line lines up with its cell grid.
    ///
    /// When it does not (a styled run drawn in a bold, italic, or fallback face that advances
    /// differently), the line is shaped in full from now on, until its text changes or the
    /// editor font does.
    pub(crate) fn check_window(
        &mut self,
        buffer_line: usize,
        cells: &CellIndex,
        range: Range<usize>,
        shaped: &ShapedLine,
    ) -> bool {
        #[cfg(test)]
        if self.trust_shaped_windows {
            return true;
        }
        let glyphs = shaped
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|glyph| (glyph.index, glyph.position.x));
        let text = cells.text().get(range).unwrap_or_default();
        let on_grid = glyphs_on_grid(text, cells.x_for_column(1), glyphs, shaped.width);
        if !on_grid && let Some(entry) = self.lines.get_mut(&buffer_line) {
            entry.index = None;
        }
        on_grid
    }

    fn cell_widths(&mut self, window: &Window) -> Option<&mut CellWidths> {
        #[cfg(test)]
        if self.cells.is_none()
            && let Some(advance) = self.forced_advance
        {
            self.cells = Some(Some(CellWidths::with_advance(advance)));
        }
        if self.cells.is_none() {
            let (font, font_size) = self.font.clone()?;
            let font_size = Pixels::from(f32::from_bits(font_size));
            self.cells = Some(CellWidths::detect(glyph_starts(window, font, font_size)));
        }
        self.cells.as_mut().and_then(Option::as_mut)
    }
}

/// Shapes `text` in the editor font and returns every glyph's x followed by the width.
fn glyph_starts(window: &Window, font: Font, font_size: Pixels) -> impl FnMut(&str) -> Vec<Pixels> {
    let text_system = window.text_system().clone();
    move |text: &str| {
        let layout = text_system.layout_line(
            text,
            font_size,
            &[TextRun {
                len: text.len(),
                font: font.clone(),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        let mut starts: Vec<Pixels> = layout
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|glyph| glyph.position.x)
            .collect();
        starts.push(layout.width);
        starts
    }
}

/// The columns of a long line to shape so that text x range `visible` (plus a margin) is covered.
///
/// Edges snap to [`WINDOW_QUANTUM_COLUMNS`], so the window only changes after scrolling a band.
pub(crate) fn window_columns(
    visible: &Range<Pixels>,
    advance: Pixels,
    columns: usize,
) -> Range<usize> {
    if advance <= px(0.) {
        return 0..columns;
    }
    let advance = f32::from(advance);
    let left = (f32::from(visible.start) / advance).floor().max(0.) as usize;
    let right = (f32::from(visible.end) / advance).ceil().max(0.) as usize;
    let start = left.saturating_sub(WINDOW_MARGIN_COLUMNS) / WINDOW_QUANTUM_COLUMNS
        * WINDOW_QUANTUM_COLUMNS;
    let end = right
        .saturating_add(WINDOW_MARGIN_COLUMNS)
        .div_ceil(WINDOW_QUANTUM_COLUMNS)
        .saturating_mul(WINDOW_QUANTUM_COLUMNS);
    start.min(columns)..end.min(columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cover_the_viewport_with_a_margin_and_snap_to_bands() {
        let window = window_columns(&(px(0.)..px(800.)), px(8.), 70_000);
        assert_eq!(window, 0..256);
        let window = window_columns(&(px(80_000.)..px(80_800.)), px(8.), 70_000);
        assert!(window.start <= 10_000 - WINDOW_MARGIN_COLUMNS);
        assert!(window.end >= 10_100 + WINDOW_MARGIN_COLUMNS);
        assert_eq!(window.start % WINDOW_QUANTUM_COLUMNS, 0);
        assert_eq!(window.end % WINDOW_QUANTUM_COLUMNS, 0);
        // A short scroll inside the band keeps the same window.
        let nudged = window_columns(&(px(80_040.)..px(80_840.)), px(8.), 70_000);
        assert_eq!(window, nudged);
        // Clamped to the line.
        assert_eq!(window_columns(&(px(0.)..px(800.)), px(8.), 50), 0..50);
    }
}
