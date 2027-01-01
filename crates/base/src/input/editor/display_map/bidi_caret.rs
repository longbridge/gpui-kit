//! Caret geometry for shaped lines that contain right-to-left text.
//!
//! GPUI's [`LineLayout::x_for_index`], [`LineLayout::index_for_x`] and
//! [`LineLayout::closest_index_for_x`] walk glyphs in paint order and assume
//! that a glyph's logical byte index and its x rise together. That holds for
//! left-to-right runs, but in a right-to-left run glyphs are painted left to
//! right while their source indices descend, so the scan collapses the caret at
//! the wrong end: the logical end of an RTL line resolves to the line's width,
//! which is its visual right edge, the *start*.
//!
//! [`BidiCaretMap`] rebuilds the mapping from the shaped glyph positions and the
//! line's Unicode bidi levels. A glyph in a right-to-left run has its caret
//! (the boundary before it in logical order) on its right edge; a glyph in a
//! left-to-right run has it on its left edge. Hit testing walks the glyphs in
//! paint order and picks the nearer edge.

use gpui::{Half as _, LineLayout, Pixels, ShapedRun, px};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

/// Whether `text` has characters written from right to left.
pub(super) fn has_rtl(text: &str) -> bool {
    !text.is_ascii()
        && text
            .chars()
            .any(|c| matches!(bidi_class(c), BidiClass::R | BidiClass::AL | BidiClass::AN))
}

/// [`LineLayout::x_for_index`] of a line that needs no [`BidiCaretMap`], without
/// a walk over the glyphs before `index`: they are in byte order.
pub(super) fn x_for_index_in_order(layout: &LineLayout, index: usize) -> Pixels {
    let ends_after = |run: &&ShapedRun| run.glyphs.last().is_some_and(|last| last.index >= index);
    layout
        .runs
        .iter()
        .find(ends_after)
        .map_or(layout.width, |run| {
            let glyph = run.glyphs.partition_point(|glyph| glyph.index < index);
            run.glyphs[glyph].position.x
        })
}

/// One glyph in paint order, with the geometry the map needs.
#[derive(Clone, Copy, Debug)]
struct VisualGlyph {
    /// Left edge.
    x: Pixels,
    /// Right edge: the next glyph's left edge, or the line's width.
    right: Pixels,
    /// Logical byte offset of the glyph's source character.
    index: usize,
    /// Whether the glyph belongs to a right-to-left run.
    rtl: bool,
}

/// Maps logical byte offsets to visual x positions, and back, on one line.
#[derive(Clone, Debug)]
pub(crate) struct BidiCaretMap {
    /// Caret x for every byte boundary, `0..=len`.
    x_by_index: Vec<Pixels>,
    /// Glyphs in paint order.
    glyphs: Vec<VisualGlyph>,
    /// The distinct glyph source indices, ascending, to find a cluster's end.
    cluster_starts: Vec<usize>,
    len: usize,
    width: Pixels,
}

impl BidiCaretMap {
    /// Builds the map for `layout`, shaped from `text` in a paragraph of the
    /// direction of `paragraph`, or in that of `text` itself for `None`.
    ///
    /// The layout may start with a direction mark that is not in `text`. The map leaves it out.
    ///
    /// Returns `None` for a line without right-to-left text whose glyphs are
    /// already in byte order: there GPUI's own lookups are exact and cheaper.
    pub(crate) fn new(layout: &LineLayout, text: &str, paragraph: Option<Level>) -> Option<Self> {
        let len = text.len();
        let mark = layout.len.saturating_sub(len);
        if len == 0 {
            return None;
        }

        // Punctuation of a right-to-left paragraph reads right to left on its own too.
        let has_rtl = has_rtl(text) || paragraph.is_some_and(|level| level.is_rtl());
        let in_byte_order = layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .map(|glyph| glyph.index)
            .is_sorted();
        if !has_rtl && in_byte_order {
            return None;
        }

        let bidi = BidiInfo::new(text, paragraph);
        if bidi.levels.is_empty() {
            return None;
        }
        let level_at = |index: usize| bidi.levels.get(index).copied().unwrap_or(Level::ltr());

        // Paint order is x order. Runs are stored in logical order, so the
        // glyphs of reordered runs are sorted rather than taken as they come.
        let mut raw: Vec<(Pixels, usize)> = layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .filter(|glyph| glyph.index >= mark)
            .map(|glyph| (glyph.position.x, (glyph.index - mark).min(len)))
            .collect();
        if raw.is_empty() {
            return None;
        }
        raw.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

        // A glyph ends where the next one to its right starts. Glyphs at the same x (marks)
        // share that edge, and the last ones end with the line.
        let mut glyphs: Vec<VisualGlyph> = Vec::with_capacity(raw.len());
        let mut next_x = None;
        for &(x, index) in raw.iter().rev() {
            let right = match glyphs.last() {
                Some(previous) if previous.x == x => previous.right,
                _ => next_x.unwrap_or(layout.width.max(x)),
            };
            next_x = Some(x);
            glyphs.push(VisualGlyph {
                x,
                right,
                index,
                rtl: level_at(index).is_rtl(),
            });
        }
        glyphs.reverse();

        // The boundary before a glyph: its right edge in an RTL run, its left
        // edge in an LTR one. Several glyphs may share an index (marks); keep
        // the edge on the outside of the cluster.
        let mut x_by_index: Vec<Option<Pixels>> = vec![None; len + 1];
        for glyph in &glyphs {
            let x = if glyph.rtl { glyph.right } else { glyph.x };
            x_by_index[glyph.index] = Some(match x_by_index[glyph.index] {
                Some(previous) if glyph.rtl => previous.max(x),
                Some(previous) => previous.min(x),
                None => x,
            });
        }

        // Only the glyphs have a boundary so far.
        let mut cluster_starts = Vec::with_capacity(glyphs.len());
        cluster_starts.extend((0..=len).filter(|&index| x_by_index[index].is_some()));

        // The end of the line: after the last character in logical order.
        let last_index = *cluster_starts.last()?;
        if last_index < len {
            x_by_index[len] = Some(if level_at(last_index).is_rtl() {
                glyphs
                    .iter()
                    .filter(|glyph| glyph.index == last_index)
                    .map(|glyph| glyph.x)
                    .min()
                    .unwrap_or(px(0.))
            } else {
                glyphs
                    .iter()
                    .filter(|glyph| glyph.index == last_index)
                    .map(|glyph| glyph.right)
                    .max()
                    .unwrap_or(layout.width)
            });
        }

        // A boundary with no glyph of its own sits inside a ligature or an
        // unshaped byte sequence: snap it to the end of that cluster, the same
        // side an IME commit is snapped to.
        let mut next = None;
        for slot in x_by_index.iter_mut().rev() {
            match *slot {
                Some(x) => next = Some(x),
                None => *slot = next,
            }
        }
        let first = x_by_index
            .iter()
            .flatten()
            .next()
            .copied()
            .unwrap_or(px(0.));
        let x_by_index: Vec<Pixels> = x_by_index.into_iter().map(|x| x.unwrap_or(first)).collect();

        Some(Self {
            x_by_index,
            glyphs,
            cluster_starts,
            len,
            width: layout.width,
        })
    }

    /// The width of the line.
    pub(crate) fn width(&self) -> Pixels {
        self.width
    }

    /// The caret x for a logical byte offset.
    pub(crate) fn x_for_index(&self, index: usize) -> Pixels {
        self.x_by_index[index.min(self.len)]
    }

    /// The logical byte offset closest to a visual x.
    pub(crate) fn closest_index_for_x(&self, x: Pixels) -> usize {
        let Some(first) = self.glyphs.first().copied() else {
            return 0;
        };
        let glyph = if x <= first.x {
            first
        } else {
            self.glyphs
                .iter()
                .rev()
                .find(|glyph| glyph.x <= x)
                .copied()
                .unwrap_or(first)
        };

        let mid = glyph.x + (glyph.right - glyph.x).half();
        let end = self.cluster_end(glyph.index);
        match (glyph.rtl, x < mid) {
            (true, true) | (false, false) => end,
            (true, false) | (false, true) => glyph.index,
        }
    }

    /// The first glyph index after the cluster that starts at `index`.
    fn cluster_end(&self, index: usize) -> usize {
        match self.cluster_starts.binary_search(&index) {
            Ok(ix) => self.cluster_starts.get(ix + 1).copied().unwrap_or(self.len),
            Err(ix) => self.cluster_starts.get(ix).copied().unwrap_or(self.len),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{FontId, GlyphId, ShapedGlyph, point};

    /// A shaped line whose glyphs are given in paint order as
    /// `(logical index, x)`, each `advance` wide.
    fn layout(text: &str, glyphs: &[(usize, f32)], advance: f32) -> LineLayout {
        let width = glyphs
            .iter()
            .map(|(_, x)| x + advance)
            .fold(0.0_f32, f32::max);
        let glyphs = glyphs
            .iter()
            .map(|&(index, x)| ShapedGlyph {
                id: GlyphId(0),
                position: point(px(x), px(0.)),
                index,
                is_emoji: false,
            })
            .collect();
        LineLayout {
            font_size: px(10.),
            width: px(width),
            ascent: px(8.),
            descent: px(2.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs,
            }],
            len: text.len(),
        }
    }

    fn map(text: &str, glyphs: &[(usize, f32)], advance: f32) -> BidiCaretMap {
        BidiCaretMap::new(&layout(text, glyphs, advance), text, None)
            .expect("a bidi line has a map")
    }

    #[test]
    fn a_line_in_byte_order_needs_no_walk() {
        // "éb" and "ffi" as a ligature, in runs of two fonts around an empty one.
        let text = "ébffi";
        let mut line = layout(text, &[(0, 0.), (2, 10.)], 10.);
        let end = layout(text, &[(3, 20.)], 15.);
        let empty = layout(text, &[], 0.);
        line.runs.extend(empty.runs.into_iter().chain(end.runs));
        line.width = end.width;
        assert!(BidiCaretMap::new(&line, text, None).is_none());
        for index in 0..=text.len() {
            assert_eq!(x_for_index_in_order(&line, index), line.x_for_index(index));
        }
        assert_eq!(x_for_index_in_order(&line, text.len()), px(35.));
    }

    #[test]
    fn left_to_right_lines_need_no_map() {
        assert!(
            BidiCaretMap::new(
                &layout("abc", &[(0, 0.), (1, 10.), (2, 20.)], 10.),
                "abc",
                None
            )
            .is_none()
        );
    }

    #[test]
    fn a_lone_rtl_glyph_keeps_both_edges() {
        // One Arabic letter: no descending pair to detect it by, but the
        // boundary before it is still its right edge.
        let map = map("م", &[(0, 0.)], 10.);
        assert_eq!(map.x_for_index(0), px(10.));
        assert_eq!(map.x_for_index(2), px(0.));
        assert_eq!(map.closest_index_for_x(px(2.)), 2);
        assert_eq!(map.closest_index_for_x(px(8.)), 0);
    }

    #[test]
    fn a_row_without_letters_follows_its_paragraph() {
        let line = layout(".", &[(0, 0.)], 10.);
        let map = BidiCaretMap::new(&line, ".", Some(Level::rtl())).unwrap();
        assert_eq!(map.x_for_index(0), px(10.));
        assert_eq!(map.x_for_index(1), px(0.));
        assert!(BidiCaretMap::new(&line, ".", Some(Level::ltr())).is_none());
    }

    #[test]
    fn rtl_caret_walks_right_to_left() {
        // "مرحبا": five two-byte letters painted left to right, so the
        // leftmost glyph is the last logical letter.
        let text = "مرحبا";
        let glyphs = [(8, 0.), (6, 10.), (4, 20.), (2, 30.), (0, 40.)];
        let map = map(text, &glyphs, 10.);

        assert_eq!(map.x_for_index(0), px(50.));
        assert_eq!(map.x_for_index(2), px(40.));
        assert_eq!(map.x_for_index(4), px(30.));
        assert_eq!(map.x_for_index(6), px(20.));
        assert_eq!(map.x_for_index(8), px(10.));
        assert_eq!(map.x_for_index(10), px(0.));

        // A click in the left half of an RTL glyph lands after it.
        assert_eq!(map.closest_index_for_x(px(2.)), 10);
        assert_eq!(map.closest_index_for_x(px(8.)), 8);
        assert_eq!(map.closest_index_for_x(px(45.)), 0);
        assert_eq!(map.closest_index_for_x(px(35.)), 2);
    }

    #[test]
    fn mixed_runs_keep_each_direction() {
        // "aم": a Latin `a` then one Arabic letter. The Arabic glyph keeps its
        // right edge for the boundary before it, its left edge for the end.
        let text = "aم";
        let map = map(text, &[(0, 0.), (1, 10.)], 10.);

        assert_eq!(map.x_for_index(0), px(0.));
        assert_eq!(map.x_for_index(1), px(20.));
        assert_eq!(map.x_for_index(3), px(10.));

        assert_eq!(map.closest_index_for_x(px(5.)), 1);
        assert_eq!(map.closest_index_for_x(px(12.)), 3);
        assert_eq!(map.closest_index_for_x(px(18.)), 1);
    }

    #[test]
    fn a_ligature_snaps_its_interior_to_the_cluster_end() {
        // "مرح": a two-letter ligature at 0..4 shaped as one glyph at x 10,
        // then the last letter at x 0. Boundaries 1..3 have no glyph.
        let text = "مرح";
        let map = map(text, &[(4, 0.), (0, 10.)], 10.);
        assert_eq!(map.x_for_index(1), map.x_for_index(4));
        assert_eq!(map.x_for_index(2), map.x_for_index(4));
        assert_eq!(map.x_for_index(3), map.x_for_index(4));
    }
}
