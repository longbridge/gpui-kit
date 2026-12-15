//! Indent guide layout for the visible rows, without GPUI.
//!
//! The element hands in the indentation of each visible line (`None` for a
//! blank line) plus the nearest non-blank indentation above and below the
//! viewport. [`row_guides`] answers how many guides each row draws and which
//! one belongs to the block that holds the cursor.

/// The guides of one visible row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct RowGuides {
    /// Number of guides, at columns `0, width, 2 * width, …`.
    pub count: usize,
    /// Index of the guide drawn as the active one, if this row has it.
    pub active: Option<usize>,
}

/// Lines scanned above and below the viewport to find the nearest non-blank
/// line. Keeps the look-around bounded in files with long blank runs.
pub(crate) const CONTEXT_SCAN_LINES: usize = 200;

/// Lays out the guides of the visible rows.
///
/// - `rows`: indentation in columns of each visible line, `None` if blank.
/// - `above` / `below`: indentation of the nearest non-blank line before the
///   first and after the last row (`None` at the document edge, read as 0).
/// - `width`: guide step in columns (the tab size).
/// - `cursor`: index into `rows` of the cursor line, if it is visible.
///
/// A blank line sits one level inside the shallower of its non-blank
/// neighbours (never deeper than the other one), so guides run through blank
/// lines anywhere inside a block, including right after its opener and right
/// before its closer.
///
/// The active guide is the one of the block that holds the cursor: the block
/// a line opens when the cursor is on its opener, the block it closes when the
/// cursor is on its closer, and otherwise the innermost guide of the cursor
/// line, as in VS Code.
pub(crate) fn row_guides(
    rows: &[Option<usize>],
    above: Option<usize>,
    below: Option<usize>,
    width: usize,
    cursor: Option<usize>,
) -> Vec<RowGuides> {
    if width == 0 {
        return vec![RowGuides::default(); rows.len()];
    }
    let effective = effective_indents(rows, above.unwrap_or(0), below.unwrap_or(0), width);
    let mut guides: Vec<RowGuides> = effective
        .iter()
        .map(|&indent| RowGuides {
            count: indent.div_ceil(width),
            active: None,
        })
        .collect();

    if let Some((level, range)) =
        cursor.and_then(|c| active_block(rows, &guides, &effective, above, below, width, c))
    {
        for row in &mut guides[range] {
            row.active = Some(level);
        }
    }
    guides
}

/// Indentation of every row, with blank rows filled in from their neighbours.
fn effective_indents(
    rows: &[Option<usize>],
    above: usize,
    below: usize,
    width: usize,
) -> Vec<usize> {
    let mut previous = Vec::with_capacity(rows.len());
    let mut last = above;
    for row in rows {
        if let Some(indent) = row {
            last = *indent;
        }
        previous.push(last);
    }
    let mut effective = vec![0; rows.len()];
    let mut next = below;
    for (ix, row) in rows.iter().enumerate().rev() {
        effective[ix] = match row {
            Some(indent) => {
                next = *indent;
                *indent
            }
            None => blank_indent(previous[ix], next, width),
        };
    }
    effective
}

/// Indentation of a blank line between lines indented `previous` and `next`.
fn blank_indent(previous: usize, next: usize, width: usize) -> usize {
    let (low, high) = (previous.min(next), previous.max(next));
    (low + width).min(high)
}

/// The active guide level and the rows (half-open) that draw it.
fn active_block(
    rows: &[Option<usize>],
    guides: &[RowGuides],
    effective: &[usize],
    above: Option<usize>,
    below: Option<usize>,
    width: usize,
    cursor: usize,
) -> Option<(usize, std::ops::Range<usize>)> {
    let cursor_indent = *effective.get(cursor)?;
    let is_blank = rows.get(cursor)?.is_none();
    let next = rows[cursor + 1..]
        .iter()
        .find_map(|row| *row)
        .or(below)
        .unwrap_or(0);
    let previous = rows[..cursor]
        .iter()
        .rev()
        .find_map(|row| *row)
        .or(above)
        .unwrap_or(0);
    let covers = |row: usize, level: usize| guides[row].count > level;

    if !is_blank && next > cursor_indent {
        // The cursor line opens a block: its guide runs below it.
        let level = cursor_indent.div_ceil(width);
        let end = (cursor + 1..rows.len())
            .find(|&row| !covers(row, level))
            .unwrap_or(rows.len());
        return (end > cursor + 1).then_some((level, cursor + 1..end));
    }
    if !is_blank && previous > cursor_indent {
        // The cursor line closes a block: its guide runs above it.
        let level = cursor_indent.div_ceil(width);
        let start = (0..cursor)
            .rev()
            .find(|&row| !covers(row, level))
            .map_or(0, |row| row + 1);
        return (start < cursor).then_some((level, start..cursor));
    }
    let level = guides[cursor].count.checked_sub(1)?;
    let start = (0..cursor)
        .rev()
        .find(|&row| !covers(row, level))
        .map_or(0, |row| row + 1);
    let end = (cursor..rows.len())
        .find(|&row| !covers(row, level))
        .unwrap_or(rows.len());
    Some((level, start..end))
}

#[cfg(test)]
mod tests {
    use super::{RowGuides, row_guides};

    fn counts(
        rows: &[Option<usize>],
        above: Option<usize>,
        below: Option<usize>,
        width: usize,
    ) -> Vec<usize> {
        row_guides(rows, above, below, width, None)
            .iter()
            .map(|g| g.count)
            .collect()
    }

    fn active(guides: &[RowGuides]) -> Vec<Option<usize>> {
        guides.iter().map(|g| g.active).collect()
    }

    #[test]
    fn one_guide_per_indentation_level() {
        let rows = [Some(0), Some(4), Some(8), Some(4), Some(0)];
        assert_eq!(counts(&rows, None, None, 4), vec![0, 1, 2, 1, 0]);
    }

    #[test]
    fn follows_the_tab_size() {
        let rows = [Some(0), Some(2), Some(4), Some(6)];
        assert_eq!(counts(&rows, None, None, 2), vec![0, 1, 2, 3]);
        assert_eq!(counts(&rows, None, None, 4), vec![0, 1, 1, 2]);
    }

    #[test]
    fn blank_lines_inside_a_block_keep_their_guides() {
        let rows = [Some(0), Some(8), None, None, Some(8), Some(0)];
        assert_eq!(counts(&rows, None, None, 4), vec![0, 2, 2, 2, 2, 0]);
    }

    #[test]
    fn blank_lines_at_a_block_end_stay_one_level_inside() {
        let rows = [Some(4), Some(8), None, Some(4)];
        assert_eq!(counts(&rows, None, None, 4), vec![1, 2, 2, 1]);
        let rows = [Some(0), Some(12), None, Some(0)];
        assert_eq!(counts(&rows, None, None, 4), vec![0, 3, 1, 0]);
    }

    #[test]
    fn blank_line_after_an_opener_keeps_the_guide() {
        // class X {
        //
        //     fn a() {}
        // }
        let rows = [Some(0), None, Some(4), Some(0)];
        assert_eq!(counts(&rows, None, None, 4), vec![0, 1, 1, 0]);
    }

    #[test]
    fn blank_line_before_a_closer_keeps_the_guide() {
        let rows = [Some(0), Some(4), None, Some(0)];
        assert_eq!(counts(&rows, None, None, 4), vec![0, 1, 1, 0]);
    }

    #[test]
    fn blank_rows_at_the_viewport_edges_use_the_context() {
        let rows = [None, Some(8), None];
        assert_eq!(counts(&rows, Some(8), Some(4), 4), vec![2, 2, 2]);
        assert_eq!(counts(&rows, Some(8), Some(0), 4), vec![2, 2, 1]);
        assert_eq!(counts(&rows, None, None, 4), vec![1, 2, 1]);
    }

    #[test]
    fn zero_width_draws_nothing() {
        let rows = [Some(4), Some(8)];
        assert_eq!(counts(&rows, None, None, 0), vec![0, 0]);
    }

    #[test]
    fn no_cursor_highlights_nothing() {
        let rows = [Some(0), Some(4), Some(8), Some(4), Some(0)];
        assert_eq!(
            active(&row_guides(&rows, None, None, 4, None)),
            vec![None; 5]
        );
    }

    #[test]
    fn cursor_inside_a_block_highlights_its_innermost_guide() {
        // fn a() {
        //     if x {
        //         y      <- cursor
        //
        //         z
        //     }
        // }
        let rows = [Some(0), Some(4), Some(8), None, Some(8), Some(4), Some(0)];
        let guides = row_guides(&rows, None, None, 4, Some(2));
        assert_eq!(
            active(&guides),
            vec![None, None, Some(1), Some(1), Some(1), None, None]
        );
    }

    #[test]
    fn cursor_on_a_block_opener_highlights_the_block_below() {
        let rows = [Some(0), Some(4), Some(8), Some(4), Some(0)];
        let guides = row_guides(&rows, None, None, 4, Some(0));
        assert_eq!(active(&guides), vec![None, Some(0), Some(0), Some(0), None]);
    }

    #[test]
    fn cursor_on_a_block_closer_highlights_the_block_above() {
        let rows = [Some(0), Some(4), Some(8), Some(4), Some(0)];
        let guides = row_guides(&rows, None, None, 4, Some(4));
        assert_eq!(active(&guides), vec![None, Some(0), Some(0), Some(0), None]);
    }

    #[test]
    fn cursor_on_a_blank_line_highlights_its_block() {
        let rows = [Some(0), Some(4), None, Some(4), Some(0)];
        let guides = row_guides(&rows, None, None, 4, Some(2));
        assert_eq!(active(&guides), vec![None, Some(0), Some(0), Some(0), None]);
    }

    #[test]
    fn blank_lines_next_to_an_opener_or_closer_keep_the_highlight() {
        let rows = [Some(0), None, Some(4), Some(0)];
        let guides = row_guides(&rows, None, None, 4, Some(0));
        assert_eq!(active(&guides), vec![None, Some(0), Some(0), None]);
        let rows = [Some(0), Some(4), None, Some(0)];
        let guides = row_guides(&rows, None, None, 4, Some(3));
        assert_eq!(active(&guides), vec![None, Some(0), Some(0), None]);
    }

    #[test]
    fn cursor_at_the_top_level_highlights_nothing() {
        let rows = [Some(0), Some(0)];
        let guides = row_guides(&rows, None, None, 4, Some(1));
        assert_eq!(active(&guides), vec![None, None]);
    }

    #[test]
    fn an_active_block_reaching_past_the_viewport_stays_on_visible_rows() {
        let rows = [Some(4), Some(4)];
        let guides = row_guides(&rows, Some(4), Some(4), 4, Some(1));
        assert_eq!(active(&guides), vec![Some(0), Some(0)]);
    }
}
