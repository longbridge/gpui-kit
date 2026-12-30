//! Carets in text laid out by an earlier frame: the caret nearest a window
//! point, and where a caret is drawn. The editor host's leaf geometry and a
//! text view's hit testing share them, so both read a layout the same way.

use std::sync::Arc;

use gpui::{Bounds, Pixels, Point, TextAlign, WrappedLineLayout, point, px};

use super::editor_host::{Caret, CaretAffinity};

/// The shaped lines of one text element as a frame painted them.
pub(super) trait PaintedLines {
    /// Where the text was laid out, in window coordinates.
    fn bounds(&self) -> Bounds<Pixels>;
    fn line_height(&self) -> Pixels;
    /// The length of the text in bytes, the newlines between lines included.
    fn text_len(&self) -> usize;
    /// One layout per hard line, each wrapped into rows.
    fn lines(&self) -> &[Arc<WrappedLineLayout>];
    fn alignment(&self) -> TextAlign;

    /// The horizontal offset of a visual row, as in `glyph_boxes` at paint.
    fn row_left(&self, line: &WrappedLineLayout, row: usize) -> Pixels {
        let align = self.alignment();
        if align == TextAlign::Left {
            return Pixels::ZERO;
        }
        let unwrapped = &line.unwrapped_layout;
        let boundary = |i: usize| {
            line.wrap_boundaries.get(i).map_or(unwrapped.width, |b| {
                unwrapped.runs[b.run_ix].glyphs[b.glyph_ix].position.x
            })
        };
        let start = row.checked_sub(1).map_or(Pixels::ZERO, boundary);
        super::inline::aligned_row_left(align, self.bounds().size.width, boundary(row) - start)
    }
}

/// The nearest caret, including which side of a soft wrap was hit.
pub(super) fn whole_caret_at(layout: &impl PaintedLines, at: Point<Pixels>) -> Caret {
    let bounds = layout.bounds();
    let line_height = layout.line_height();
    let mut top = bounds.top();
    let mut start = 0;
    let lines = layout.lines();
    for (ix, line) in lines.iter().enumerate() {
        let height = line.size(line_height).height.max(line_height);
        let is_last = ix + 1 == lines.len();
        if at.y < top + height || is_last {
            let y = (at.y - top).clamp(px(0.), (height - px(1.)).max(px(0.)));
            let row = (y / line_height) as usize;
            let left = layout.row_left(line, row);
            let local = point((at.x - bounds.left() - left).max(px(0.)), y);
            let index = match line.closest_index_for_position(local, line_height) {
                Ok(ix) | Err(ix) => ix,
            };
            let index = nearer_side_of_last_glyph(line, local, row, index);
            // At the next row's start the click was on this row's end.
            return if wrap_starts(line).nth(row) == Some(index) {
                Caret::upstream(start + index)
            } else {
                Caret::new(start + index)
            };
        }
        top += height;
        start += line.len() + 1;
    }
    Caret::new(0)
}

/// `index`, unless it is the end of `line` and `local`, a point in the line,
/// is nearer the start of the line's last glyph.
///
/// GPUI rounds a point over the last glyph of a line up to the end of the
/// line, whichever half of the glyph it is in, as it has no next glyph to
/// measure the point against.
fn nearer_side_of_last_glyph(
    line: &WrappedLineLayout,
    local: Point<Pixels>,
    row: usize,
    index: usize,
) -> usize {
    let layout = &line.unwrapped_layout;
    if index != layout.len {
        return index;
    }
    let Some(last) = layout.runs.iter().flat_map(|run| &run.glyphs).last() else {
        return index;
    };
    // `local` is measured from the left of its row.
    let row_start = match row.checked_sub(1) {
        None => 0,
        Some(wrap) => match line.wrap_boundaries.get(wrap) {
            Some(boundary) => layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index,
            None => return index,
        },
    };
    if last.index < row_start {
        return index;
    }
    let x = local.x + layout.x_for_index(row_start);
    if x - last.position.x < layout.width - x {
        last.index
    } else {
        index
    }
}

/// The byte offsets where each soft-wrapped row after the first starts.
fn wrap_starts(line: &WrappedLineLayout) -> impl Iterator<Item = usize> + '_ {
    line.wrap_boundaries
        .iter()
        .map(|b| line.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix].index)
}

/// The top of `caret` in a whole-leaf layout, on the row its affinity names.
pub(super) fn whole_position_for_caret(
    layout: &impl PaintedLines,
    caret: Caret,
) -> Option<Point<Pixels>> {
    let index = caret.index.min(layout.text_len());
    let line_height = layout.line_height();
    let mut origin = layout.bounds().origin;
    let mut start = 0;
    for line in layout.lines() {
        if index <= start + line.len() {
            let local = index - start;
            let unwrapped = &line.unwrapped_layout;
            // Row starts: 0, then each wrap. Pick the last row starting at or
            // before `local`; upstream steps back off a row that starts there.
            let mut row = 0;
            let mut row_start = 0;
            for (ix, wrap) in wrap_starts(line).enumerate() {
                if wrap < local || (wrap == local && caret.affinity == CaretAffinity::Downstream) {
                    row = ix + 1;
                    row_start = wrap;
                } else {
                    break;
                }
            }
            let x = unwrapped.x_for_index(local) - unwrapped.x_for_index(row_start);
            return Some(origin + point(x + layout.row_left(line, row), line_height * row as f32));
        }
        start += line.len() + 1;
        origin.y += line.size(line_height).height;
    }
    None
}
