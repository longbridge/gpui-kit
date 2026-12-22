//! The stripes and rules below a striped table's last row, painted from the list's bounds of the frame being laid out.

use gpui::{
    App, Bounds, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels,
    Point, Styled as _, UniformListDecoration, Window, div, prelude::FluentBuilder as _, px,
};

use crate::theme::ThemeToken;

/// What fills the viewport below the last row.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Fill {
    /// Filler rows after the last row; the last of them may be cut off by the viewport.
    pub rows: usize,
    /// The rows end above the viewport's bottom, so the last row needs a rule under it.
    pub rule_under_last: bool,
}

/// A gap this small is layout rounding, not a row.
const GAP_EPSILON: f32 = 0.01;

/// The fill below `item_count` rows when the viewport's bottom is `viewport_bottom` under the first row's top.
pub(super) fn fill(item_count: usize, item_height: f32, viewport_bottom: f32) -> Fill {
    let gap = viewport_bottom - item_height * item_count as f32;
    // A NaN measurement is no gap either.
    if item_count == 0
        || item_height.is_nan()
        || gap.is_nan()
        || item_height <= 0.
        || gap <= GAP_EPSILON
    {
        return Fill {
            rows: 0,
            rule_under_last: false,
        };
    }
    Fill {
        rows: (gap / item_height).ceil() as usize,
        rule_under_last: true,
    }
}

/// A [`gpui::UniformList`] decoration: it takes no mouse input, so the fill never gets a click, hover or menu.
pub(super) struct StripeFill {
    pub stripe: ThemeToken,
    pub rule: Hsla,
    /// The table row the list's first item is: frozen rows sit above the list and count in the stripes.
    pub first_row: usize,
    /// The last row already draws its own rule (selected, or the right-clicked row's frame).
    pub last_row_has_rule: bool,
}

impl UniformListDecoration for StripeFill {
    fn compute(
        &self,
        _visible_range: std::ops::Range<usize>,
        bounds: Bounds<Pixels>,
        scroll_offset: Point<Pixels>,
        item_height: Pixels,
        item_count: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> gpui::AnyElement {
        let bottom = bounds.size.height - scroll_offset.y;
        let fill = fill(item_count, item_height.into(), bottom.into());
        let last_bottom = item_height * item_count as f32;

        div()
            .relative()
            .w(bounds.size.width)
            .h(bottom.max(last_bottom))
            .when(fill.rule_under_last && !self.last_row_has_rule, |root| {
                root.child(
                    div()
                        .absolute()
                        .top(last_bottom - px(1.))
                        .left_0()
                        .w_full()
                        .h(px(1.))
                        .bg(self.rule)
                        .debug_selector(|| "table-last-row-rule".into()),
                )
            })
            .children((item_count..item_count + fill.rows).map(|ix| {
                div()
                    .absolute()
                    .top(item_height * ix as f32)
                    .left_0()
                    .w_full()
                    .h(item_height)
                    .border_b_1()
                    .border_color(self.rule)
                    .when((self.first_row + ix) % 2 != 0, |row| row.bg(self.stripe))
                    .debug_selector(move || format!("table-filler:{ix}"))
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill_of(rows: usize, rule_under_last: bool) -> Fill {
        Fill {
            rows,
            rule_under_last,
        }
    }

    #[test]
    fn a_short_list_is_filled_down_to_the_viewport_with_a_last_clipped_row() {
        // 3 rows of 24 end at 72; a 300 viewport leaves 228, which is 9.5 rows.
        assert_eq!(fill(3, 24., 300.), fill_of(10, true));
    }

    #[test]
    fn a_list_that_fits_exactly_has_no_fill_and_no_extra_rule() {
        assert_eq!(fill(10, 24., 240.), fill_of(0, false));
    }

    #[test]
    fn a_gap_of_one_pixel_is_a_row_and_a_rule() {
        assert_eq!(fill(10, 24., 241.), fill_of(1, true));
    }

    #[test]
    fn more_rows_than_fit_have_no_fill_even_when_scrolled() {
        assert_eq!(fill(100, 24., 300.), fill_of(0, false));
        // Scrolled to the end the viewport's bottom is the end of the rows.
        assert_eq!(fill(100, 24., 100. * 24.), fill_of(0, false));
        assert_eq!(fill(100, 24., 1500.), fill_of(0, false));
    }

    #[test]
    fn rounding_noise_is_not_a_row() {
        assert_eq!(fill(10, 24., 240.004), fill_of(0, false));
        assert_eq!(fill(10, 24., 239.996), fill_of(0, false));
    }

    #[test]
    fn nothing_degenerate_draws_anything() {
        assert_eq!(fill(0, 24., 300.), fill_of(0, false));
        assert_eq!(fill(3, 0., 300.), fill_of(0, false));
        assert_eq!(fill(3, -24., 300.), fill_of(0, false));
        assert_eq!(fill(3, f32::NAN, 300.), fill_of(0, false));
        assert_eq!(fill(3, 24., f32::NAN), fill_of(0, false));
    }
}
