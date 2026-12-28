//! Tab stops for shaped lines.
//!
//! The platform shapers do not agree on what a `\t` is: DirectWrite gives it
//! no width at all, CoreText uses its own default stops. Neither knows the
//! editor's tab size. So a line is shaped as is and its tabs are then widened
//! to the next tab stop, by moving every glyph after a tab to the right. The
//! caret, hit testing and selection all read glyph positions, so they follow.

use std::sync::Arc;

use gpui::{Font, LineLayout, Pixels, ShapedGlyph, ShapedLine, ShapedRun, WindowTextSystem, px};

/// The distance between two tab stops: `tab_size` spaces of `font`.
pub(crate) fn tab_stop_width(
    text_system: &WindowTextSystem,
    font: &Font,
    font_size: Pixels,
    tab_size: usize,
) -> Pixels {
    let font_id = text_system.resolve_font(font);
    text_system.layout_width(font_id, font_size, ' ') * tab_size as f32
}

/// Widens each tab of `line` to end on the next multiple of `stop`.
///
/// Stops are counted from the start of `line`, so a soft-wrapped row starts
/// its own stops, the same way the wrapper measures it.
pub(crate) fn expand_tabs(line: &mut ShapedLine, stop: Pixels) {
    if let Some(layout) = expanded_layout(line, &line.text, stop) {
        **line = Arc::new(layout);
    }
}

/// The width of `layout` (shaped from `text`) once its tabs are expanded.
pub(crate) fn expanded_width(layout: &LineLayout, text: &str, stop: Pixels) -> Pixels {
    if stop <= px(0.) {
        return layout.width;
    }

    layout.width
        + tab_shifts(layout, text, stop)
            .last()
            .map_or(px(0.), |(_, shift)| shift)
}

/// Cumulative shifts after each tab, in text order.
fn tab_shifts<'a>(
    layout: &'a LineLayout,
    text: &'a str,
    stop: Pixels,
) -> impl Iterator<Item = (usize, Pixels)> + 'a {
    let mut glyphs = layout.runs.iter().flat_map(|run| &run.glyphs).peekable();
    // Tab boundaries increase monotonically. Keep the cursor between lookups
    // instead of restarting LineLayout::x_for_index's scan for every tab.
    let mut x_for_index = move |index| {
        while glyphs.peek().is_some_and(|glyph| glyph.index < index) {
            glyphs.next();
        }
        glyphs.peek().map_or(layout.width, |glyph| glyph.position.x)
    };

    // Keep the cumulative shift in double precision. Rounding it to Pixels
    // after every tab can put a stop just below its boundary, making the next
    // tab land on that same stop instead of advancing.
    let stop = f64::from(f32::from(stop));
    text.match_indices('\t').scan(0_f64, move |shift, (ix, _)| {
        let start = f64::from(f32::from(x_for_index(ix))) + *shift;
        let end = f64::from(f32::from(x_for_index(ix + 1)));
        let next_stop = next_tab_stop(start, stop);
        *shift = next_stop - end;
        Some((ix, px(*shift as f32)))
    })
}

/// The tab stop that a tab starting at `x` ends on, for stops every `stop` pixels.
///
/// Text that fills its columns ends exactly on a stop, and the tab after it takes a whole
/// stop. Glyph positions are `f32` and can fall a hair short of that stop, which would give
/// the tab no width. So a start within `TAB_STOP_SNAP` of the next stop counts as on it. The
/// wrapper measures with the same rule, so both agree on where a tab ends.
pub(crate) fn next_tab_stop(x: f64, stop: f64) -> f64 {
    stop * ((snapped(x) / stop).floor() + 1.)
}

/// [`next_tab_stop`], or `None` when a start up to `error` away from `x` could end on another stop.
pub(crate) fn certain_tab_stop(x: f64, error: f64, stop: f64) -> Option<f64> {
    let start = snapped(x);
    let end = stop * ((start / stop).floor() + 1.);
    // The snap distance changes with the start, but by much less.
    let error = error * (1. + TAB_STOP_SNAP_RATIO);
    (start - error >= end - stop && start + error < end).then_some(end)
}

/// `x` moved right by the distance at which a start still counts as on the next stop.
fn snapped(x: f64) -> f64 {
    x + (x * TAB_STOP_SNAP_RATIO).clamp(TAB_STOP_SNAP_MIN, TAB_STOP_SNAP_MAX)
}

/// Share of a tab's start position that it may fall short of a stop and still count as on it.
/// Positions summed in `f32` drift by about half of this.
const TAB_STOP_SNAP_RATIO: f64 = 1e-4;
/// Smallest and largest snap distance, in pixels. The largest stays well under the width of a
/// character, so text that ends one column before a stop is never snapped onto it.
const TAB_STOP_SNAP_MIN: f64 = 0.01;
const TAB_STOP_SNAP_MAX: f64 = 0.5;

/// `layout` with its tabs widened, or `None` when it has none to widen.
fn expanded_layout(layout: &LineLayout, text: &str, stop: Pixels) -> Option<LineLayout> {
    if stop <= px(0.) || !text.contains('\t') {
        return None;
    }

    let shifts: Vec<_> = tab_shifts(layout, text, stop).collect();
    let shift = shifts.last().map_or(px(0.), |(_, shift)| *shift);

    let shift_after = |index: usize| {
        let tabs_before = shifts.partition_point(|&(tab, _)| tab < index);
        tabs_before
            .checked_sub(1)
            .map_or(px(0.), |last| shifts[last].1)
    };

    let runs = layout
        .runs
        .iter()
        .map(|run| ShapedRun {
            font_id: run.font_id,
            glyphs: run
                .glyphs
                .iter()
                .map(|glyph| ShapedGlyph {
                    position: gpui::point(
                        glyph.position.x + shift_after(glyph.index),
                        glyph.position.y,
                    ),
                    ..glyph.clone()
                })
                .collect(),
        })
        .collect();

    Some(LineLayout {
        font_size: layout.font_size,
        width: layout.width + shift,
        ascent: layout.ascent,
        descent: layout.descent,
        runs,
        len: layout.len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{FontId, GlyphId, point};

    /// A line where every byte is one glyph `advance` wide, except tabs,
    /// which are `tab_advance` wide.
    fn layout(text: &str, advance: f32, tab_advance: f32) -> LineLayout {
        let mut x = 0.;
        let glyphs = text
            .char_indices()
            .map(|(index, c)| {
                let glyph = ShapedGlyph {
                    id: GlyphId(0),
                    position: point(px(x), px(0.)),
                    index,
                    is_emoji: false,
                };
                x += if c == '\t' { tab_advance } else { advance };
                glyph
            })
            .collect();
        LineLayout {
            font_size: px(10.),
            width: px(x),
            ascent: px(8.),
            descent: px(2.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs,
            }],
            len: text.len(),
        }
    }

    fn xs(layout: &LineLayout) -> Vec<f32> {
        layout.runs[0]
            .glyphs
            .iter()
            .map(|glyph| f32::from(glyph.position.x))
            .collect()
    }

    #[test]
    fn leaves_lines_without_tabs_alone() {
        assert!(expanded_layout(&layout("abc", 10., 0.), "abc", px(40.)).is_none());
    }

    #[test]
    fn zero_width_tabs_reach_the_next_stop() {
        let text = "\t\tx";
        let expanded = expanded_layout(&layout(text, 10., 0.), text, px(40.)).unwrap();
        assert_eq!(xs(&expanded), vec![0., 40., 80.]);
        assert_eq!(expanded.width, px(90.));
    }

    #[test]
    fn a_tab_after_text_only_fills_up_to_the_stop() {
        let text = "ab\tc";
        let expanded = expanded_layout(&layout(text, 10., 0.), text, px(40.)).unwrap();
        assert_eq!(xs(&expanded), vec![0., 10., 20., 40.]);
    }

    #[test]
    fn a_tab_on_a_stop_takes_a_whole_stop() {
        let text = "abcd\te";
        let expanded = expanded_layout(&layout(text, 10., 0.), text, px(40.)).unwrap();
        assert_eq!(xs(&expanded)[5], 80.);
    }

    #[test]
    fn a_tab_a_hair_short_of_a_stop_takes_a_whole_stop() {
        // Six advances of 6.6 summed in `f32` end just off 39.6, the third stop of 13.2.
        for (advance, stop) in [(6.6, 13.2), (7.2, 14.4), (7.8, 15.6), (8.4, 16.8)] {
            for columns in [2, 6, 12, 22, 44, 88, 200] {
                let text = format!("{}\tx", "a".repeat(columns));
                let shaped = layout(&text, advance, 0.);
                let expanded = expanded_layout(&shaped, &text, px(stop)).unwrap();
                let after_tab = f32::from(xs(&expanded)[columns + 1]);
                let expected = advance * columns as f32 + stop;
                assert!(
                    (after_tab - expected).abs() < 0.05,
                    "advance {advance}, {columns} columns: {after_tab} is not {expected}"
                );
            }
        }
    }

    #[test]
    fn a_certain_tab_stop_is_the_same_for_every_start_within_the_error() {
        for stop in [28., 33.6, 33.72] {
            for error in [0., 0.0005, 0.02, 0.3] {
                for step in 0..40_000 {
                    let x = f64::from(step) * 0.173;
                    let ends = [x - error, x, x + error].map(|x| next_tab_stop(x, stop));
                    let same = ends.iter().all(|&end| end == ends[0]);
                    let certain = certain_tab_stop(x, error, stop);
                    assert!(certain.is_none() || same, "{x} px, {error} px off");
                    // Not `None` without a reason, up to the change of the snap distance.
                    let wider = [x - error * 1.001, x + error * 1.001];
                    let moves = wider.map(|x| next_tab_stop(x, stop)) != [ends[1]; 2];
                    assert!(certain == Some(ends[1]) || moves, "{x} px, {error} px off");
                }
            }
        }
    }

    #[test]
    fn a_tab_one_column_before_a_stop_fills_only_that_column() {
        let text = format!("{}\tx", "a".repeat(199));
        let expanded = expanded_layout(&layout(&text, 6.6, 0.), &text, px(13.2)).unwrap();
        let after_tab = f32::from(xs(&expanded)[200]);
        assert!((after_tab - 6.6 * 200.).abs() < 0.05, "{after_tab}");
    }

    #[test]
    fn fractional_stops_keep_consecutive_tabs_advancing() {
        let text = format!("{}x", "\t".repeat(256));
        for stop in [14.4, 16.8, 28.8, 33.6] {
            for tab_advance in [0., 28.] {
                let shaped = layout(&text, 10., tab_advance);
                let expanded = expanded_layout(&shaped, &text, px(stop)).unwrap();
                for (index, glyph) in expanded.runs[0].glyphs.iter().enumerate() {
                    let expected = stop * index as f32;
                    assert!(
                        (f32::from(glyph.position.x) - expected).abs() < 0.001,
                        "stop {stop}, tab advance {tab_advance}, glyph {index}: {:?}",
                        glyph.position.x,
                    );
                }
                assert_eq!(expanded_width(&shaped, &text, px(stop)), expanded.width);
            }
        }
    }

    #[test]
    fn shaper_widths_for_tabs_are_replaced() {
        let text = "\tx";
        let expanded = expanded_layout(&layout(text, 10., 28.), text, px(40.)).unwrap();
        assert_eq!(xs(&expanded), vec![0., 40.]);
        assert_eq!(expanded.width, px(50.));
    }

    #[test]
    fn a_trailing_tab_widens_the_line() {
        let text = "a\t";
        assert_eq!(
            expanded_width(&layout(text, 10., 0.), text, px(40.)),
            px(40.)
        );
    }

    #[test]
    fn tab_stops_cross_shaped_runs_and_multibyte_characters() {
        let text = "é\t中\t\tz\t";
        let mut shaped = layout(text, 10., 28.);
        let mut glyphs = std::mem::take(&mut shaped.runs[0].glyphs).into_vec();
        let remaining = glyphs.split_off(3).into_iter().collect();
        shaped.runs[0].glyphs = glyphs.into_iter().collect();
        shaped.runs.push(ShapedRun {
            font_id: FontId(1),
            glyphs: remaining,
        });

        let expanded = expanded_layout(&shaped, text, px(40.)).unwrap();
        let positions: Vec<_> = expanded
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|glyph| f32::from(glyph.position.x))
            .collect();
        assert_eq!(positions, vec![0., 10., 40., 50., 80., 120., 130.]);
        assert_eq!(expanded.width, px(160.));
        assert_eq!(expanded_width(&shaped, text, px(40.)), expanded.width);
        assert_eq!(expanded_width(&shaped, text, px(0.)), shaped.width);
    }

    #[test]
    fn expands_long_tab_separated_lines() {
        let count = 16_384;
        let text = "\tx".repeat(count);
        let shaped = layout(&text, 10., 0.);
        let expected_width = px(count as f32 * 40. + 10.);
        let expanded = expanded_layout(&shaped, &text, px(40.)).unwrap();

        assert_eq!(expanded.width, expected_width);
        assert_eq!(expanded_width(&shaped, &text, px(40.)), expected_width);
        for (ix, glyphs) in expanded.runs[0].glyphs.chunks_exact(2).enumerate() {
            let tab_start = if ix == 0 { 0. } else { ix as f32 * 40. + 10. };
            assert_eq!(glyphs[0].position.x, px(tab_start));
            assert_eq!(glyphs[1].position.x, px((ix + 1) as f32 * 40.));
        }
    }
}
