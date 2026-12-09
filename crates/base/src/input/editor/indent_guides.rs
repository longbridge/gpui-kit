//! Indent guide layout for the visible rows, without GPUI.
//!
//! The element hands in the indentation of each visible line (`None` for a
//! blank line) plus the nearest non-blank indentation above and below the
//! viewport. [`row_guides`] answers how many guides each row draws.

/// Lines scanned above and below the viewport to find the nearest non-blank
/// line. Keeps the look-around bounded in files with long blank runs.
pub(crate) const CONTEXT_SCAN_LINES: usize = 200;

/// The number of guides each visible row draws, at columns `0, width,
/// 2 * width, …`.
///
/// - `rows`: indentation in columns of each visible line, `None` if blank.
/// - `above` / `below`: indentation of the nearest non-blank line before the
///   first and after the last row (`None` at the document edge, read as 0).
/// - `width`: guide step in columns (the tab size).
///
/// A blank line sits one level inside the shallower of its non-blank
/// neighbours (never deeper than the other one), so guides run through blank
/// lines anywhere inside a block, including right after its opener and right
/// before its closer.
pub(crate) fn row_guides(
    rows: &[Option<usize>],
    above: Option<usize>,
    below: Option<usize>,
    width: usize,
) -> Vec<usize> {
    if width == 0 {
        return vec![0; rows.len()];
    }
    effective_indents(rows, above.unwrap_or(0), below.unwrap_or(0), width)
        .into_iter()
        .map(|indent| indent.div_ceil(width))
        .collect()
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

#[cfg(test)]
mod tests {
    use super::row_guides;

    #[test]
    fn one_guide_per_indentation_level() {
        let rows = [Some(0), Some(4), Some(8), Some(4), Some(0)];
        assert_eq!(row_guides(&rows, None, None, 4), vec![0, 1, 2, 1, 0]);
    }

    #[test]
    fn follows_the_tab_size() {
        let rows = [Some(0), Some(2), Some(4), Some(6)];
        assert_eq!(row_guides(&rows, None, None, 2), vec![0, 1, 2, 3]);
        assert_eq!(row_guides(&rows, None, None, 4), vec![0, 1, 1, 2]);
    }

    #[test]
    fn blank_lines_inside_a_block_keep_their_guides() {
        let rows = [Some(0), Some(8), None, None, Some(8), Some(0)];
        assert_eq!(row_guides(&rows, None, None, 4), vec![0, 2, 2, 2, 2, 0]);
    }

    #[test]
    fn blank_lines_at_a_block_end_stay_one_level_inside() {
        let rows = [Some(4), Some(8), None, Some(4)];
        assert_eq!(row_guides(&rows, None, None, 4), vec![1, 2, 2, 1]);
        let rows = [Some(0), Some(12), None, Some(0)];
        assert_eq!(row_guides(&rows, None, None, 4), vec![0, 3, 1, 0]);
    }

    #[test]
    fn blank_line_after_an_opener_keeps_the_guide() {
        // class X {
        //
        //     fn a() {}
        // }
        let rows = [Some(0), None, Some(4), Some(0)];
        assert_eq!(row_guides(&rows, None, None, 4), vec![0, 1, 1, 0]);
    }

    #[test]
    fn blank_line_before_a_closer_keeps_the_guide() {
        let rows = [Some(0), Some(4), None, Some(0)];
        assert_eq!(row_guides(&rows, None, None, 4), vec![0, 1, 1, 0]);
    }

    #[test]
    fn blank_rows_at_the_viewport_edges_use_the_context() {
        let rows = [None, Some(8), None];
        assert_eq!(row_guides(&rows, Some(8), Some(4), 4), vec![2, 2, 2]);
        assert_eq!(row_guides(&rows, Some(8), Some(0), 4), vec![2, 2, 1]);
        assert_eq!(row_guides(&rows, None, None, 4), vec![1, 2, 1]);
    }

    #[test]
    fn zero_width_draws_nothing() {
        let rows = [Some(4), Some(8)];
        assert_eq!(row_guides(&rows, None, None, 0), vec![0, 0]);
    }
}
