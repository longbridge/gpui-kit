//! Carets in text laid out by an earlier frame: the caret nearest a window
//! point, and where a caret is drawn. The editor host's leaf geometry and a
//! text view's hit testing share them, so both read a layout the same way.

use std::sync::Arc;

use gpui::{Bounds, LineLayout, Pixels, Point, TextAlign, WrappedLineLayout, point, px};

use super::{
    editor_host::{Caret, CaretAffinity},
    inline::aligned_row_left,
};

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
        aligned_row_left(align, self.bounds().size.width, boundary(row) - start)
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
            return if wrap_start(line, row) == Some(index) {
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
    let Some(last) = layout.runs.iter().rev().find_map(|run| run.glyphs.last()) else {
        return index;
    };
    // `local` is measured from the left of its row.
    let row_start = match row.checked_sub(1) {
        None => 0,
        Some(wrap) => match wrap_start(line, wrap) {
            Some(start) => start,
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

/// The byte offset where the row after soft wrap `wrap` starts.
fn wrap_start(line: &WrappedLineLayout, wrap: usize) -> Option<usize> {
    let boundary = line.wrap_boundaries.get(wrap)?;
    Some(line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index)
}

/// `x_for_index(to) - x_for_index(from)`, where `from <= to`, in one walk: the
/// first glyph at or after `to` is never before the first at or after `from`.
fn x_between(layout: &LineLayout, from: usize, to: usize) -> Pixels {
    let mut start = None;
    let mut next = from;
    for run in &layout.runs {
        for glyph in run.glyphs.iter() {
            if glyph.index < next {
                continue;
            }
            let x = glyph.position.x;
            let start = *start.get_or_insert(x);
            if glyph.index >= to {
                return x - start;
            }
            next = to;
        }
    }
    start.map_or(Pixels::ZERO, |start| layout.width - start)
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
            let wraps = line.wrap_boundaries.as_slice();
            let wrap = |ix: usize| {
                let boundary = wraps.get(ix)?;
                Some(&unwrapped.runs[boundary.run_ix].glyphs[boundary.glyph_ix])
            };
            // The glyphs the row and the one below it start at. Pick the last
            // row starting at or before `local`; upstream steps back off a row
            // that starts there.
            let (mut row, mut first, mut next) = (0, None, wrap(0));
            while let Some(glyph) = next
                && (glyph.index < local
                    || (glyph.index == local && caret.affinity == CaretAffinity::Downstream))
            {
                row += 1;
                first = next;
                next = wrap(row);
            }
            let mut x = match first {
                None => unwrapped.x_for_index(local) - unwrapped.x_for_index(0),
                Some(first) => x_between(unwrapped, first.index, local),
            };
            let align = layout.alignment();
            if align != TextAlign::Left {
                let end = next.map_or(unwrapped.width, |glyph| glyph.position.x);
                let start = first.map_or(Pixels::ZERO, |glyph| glyph.position.x);
                x += aligned_row_left(align, layout.bounds().size.width, end - start);
            }
            return Some(origin + point(x, line_height * row as f32));
        }
        start += line.len() + 1;
        origin.y += line.size(line_height).height;
    }
    None
}
