use std::{hash::Hash, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, ElementId, Hsla, IntoElement, Pixels, Point, SharedString, Size,
    Window, point, px,
};
use gpui_component_macros::IntoPlot;

use crate::{
    ActiveTheme,
    plot::{
        AxisLabelPlacement, Curve, PathCaches, Plot, PlotAppear, PlotAxis,
        scale::{PlotValue, Scale, ScaleLinear, ScalePoint},
        shape::Line,
        tooltip::{CrossLine, Dot, Tooltip, TooltipState},
    },
};

use super::{
    AXIS_GAP, ChartAppear, HOVER_DOT_SIZE, HOVER_HALO_SIZE, PointAxes, TooltipContent, ValueExtent,
    axis_point_count, build_point_x_labels, caller_id, labeled_items, pinned_plot_mask,
    point_range, point_value_scale, reveal_mask, series_color,
};

/// One line of the chart.
struct LineSeries<T, Y> {
    y: Option<Rc<dyn Fn(&T) -> Y>>,
    stroke: Option<Hsla>,
    name: Option<SharedString>,
}

impl<T, Y> Default for LineSeries<T, Y> {
    fn default() -> Self {
        Self {
            y: None,
            stroke: None,
            name: None,
        }
    }
}

#[derive(IntoPlot)]
pub struct LineChart<T, X, Y>
where
    T: 'static,
    X: PartialEq + Into<SharedString> + 'static,
    Y: PlotValue,
{
    data: Vec<T>,
    x: Option<Rc<dyn Fn(&T) -> X>>,
    /// Never empty: the last one takes the settings that follow its `y`.
    series: Vec<LineSeries<T, Y>>,
    curve: Curve,
    dot: bool,
    tick_margin: usize,
    x_axis: bool,
    grid: bool,
    y_domain: Option<(Y, Y)>,
    point_count: Option<usize>,
    axes: PointAxes,
    frame_y: Option<(f32, ScaleLinear<Y>, ValueExtent)>,
    id: ElementId,
    accessibility_label: Option<SharedString>,
    interactive: bool,
    appear: ChartAppear,
    tooltip_content: TooltipContent<T>,
}

impl<T, X, Y> LineChart<T, X, Y>
where
    X: PartialEq + Into<SharedString> + 'static,
    Y: PlotValue,
{
    #[track_caller]
    pub fn new<I>(data: I) -> Self
    where
        I: IntoIterator<Item = T>,
    {
        Self {
            data: data.into_iter().collect(),
            series: vec![LineSeries::default()],
            curve: Default::default(),
            dot: false,
            x: None,
            tick_margin: 1,
            x_axis: true,
            grid: true,
            y_domain: None,
            point_count: None,
            axes: PointAxes::default(),
            frame_y: None,
            id: caller_id(),
            accessibility_label: None,
            interactive: true,
            appear: ChartAppear::default(),
            tooltip_content: TooltipContent::default(),
        }
    }

    /// Name this chart's [`ElementId`], replacing the default taken from the
    /// construction site.
    ///
    /// Pass one where a single construction site renders several of these
    /// charts as siblings: they share the default id, and with it one hover
    /// state and one path cache. The id must be unique among those siblings.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Name this chart for assistive technology, such as screen readers.
    ///
    /// A chart paints its data directly, so without a label it has no
    /// accessibility node and a screen reader passes over it. With one, it is an
    /// image named by `label`: say what it shows, such as
    /// `"CPU usage, last 60 seconds"`. Leave it unset for a chart that only
    /// decorates, or one whose value is already in text next to it.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Turn this chart's interactive layer on or off. On by default.
    ///
    /// A crosshair marks the hovered x. Each line with a value there gets a
    /// dot and a tooltip row. Turn this off for a decorative chart or to let
    /// another element handle the pointer without the chart taking the hover.
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Draw the data in the first time this chart is painted. On by default.
    ///
    /// The theme sets how long it takes, and the system's reduced-motion
    /// setting skips it. Turn it off for a chart that is painted again and
    /// again as it scrolls in and out of view, such as one in each row of a
    /// long list, where it would draw in every time.
    pub fn appear(mut self, appear: bool) -> Self {
        self.appear.set_enabled(appear);
        self
    }

    /// Draw the data in again whenever `key` changes, such as the symbol or
    /// period a chart shows.
    ///
    /// Without one the data draws in once, and later data paints in place.
    pub fn appear_key(mut self, key: impl Hash) -> Self {
        self.appear.set_key(key);
        self
    }

    /// Set the name of the most recently added series, shown in its tooltip row.
    ///
    /// Call after the matching [`y`](Self::y)
    /// (e.g. `.y(..).stroke(..).name("Desktop")`).
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.last_series().name = Some(name.into());
        self
    }

    /// Set the hover tooltip's title for a datum, instead of its x value.
    pub fn tooltip_title(mut self, title: impl Fn(&T) -> SharedString + 'static) -> Self {
        self.tooltip_content.set_title(title);
        self
    }

    /// Set the text of a tooltip row's value; the raw number by default.
    ///
    /// The closure receives the datum and the value the row reads, for the row
    /// of every series.
    pub fn tooltip_value(mut self, value: impl Fn(&T, f64) -> SharedString + 'static) -> Self {
        self.tooltip_content.set_value(move |d, _, v| value(d, v));
        self
    }

    /// Color a tooltip row's value, such as green or red by its sign; the
    /// tooltip's text color by default.
    ///
    /// The closure receives the same arguments as
    /// [`tooltip_value`](Self::tooltip_value).
    pub fn tooltip_value_color<H>(mut self, color: impl Fn(&T, f64) -> H + 'static) -> Self
    where
        H: Into<Hsla>,
    {
        self.tooltip_content
            .set_value_color(move |d, _, value| color(d, value));
        self
    }

    /// Draw the tooltip box's content for a datum yourself, in place of the
    /// title and rows, for a layout they cannot express such as a table.
    ///
    /// The crosshair, the dots and where the box sits stay the chart's, and
    /// [`tooltip_title`](Self::tooltip_title), [`tooltip_value`](Self::tooltip_value)
    /// and [`tooltip_value_color`](Self::tooltip_value_color) no longer apply.
    pub fn tooltip_content<E>(
        mut self,
        content: impl Fn(&T, &mut Window, &mut App) -> E + 'static,
    ) -> Self
    where
        E: IntoElement,
    {
        self.tooltip_content.set_content(content);
        self
    }

    pub fn x(mut self, x: impl Fn(&T) -> X + 'static) -> Self {
        self.x = Some(Rc::new(x));
        self
    }

    /// Add a series: a line through the value `y` gives each datum.
    ///
    /// Call again for more lines, such as `.y(..).name("Desktop")` and then
    /// `.y(..).name("Mobile")`. They share the axes and the hover tooltip.
    pub fn y(mut self, y: impl Fn(&T) -> Y + 'static) -> Self {
        if self.last_series().y.is_some() {
            self.series.push(LineSeries::default());
        }
        self.last_series().y = Some(Rc::new(y));
        self
    }

    /// Set the stroke color of the most recently added series.
    ///
    /// Defaults to the theme chart colors, cycled per series.
    pub fn stroke(mut self, stroke: impl Into<Hsla>) -> Self {
        self.last_series().stroke = Some(stroke.into());
        self
    }

    fn last_series(&mut self) -> &mut LineSeries<T, Y> {
        self.series.last_mut().expect("never empty")
    }

    pub fn natural(mut self) -> Self {
        self.curve = Curve::Natural;
        self
    }

    pub fn linear(mut self) -> Self {
        self.curve = Curve::Linear;
        self
    }

    pub fn step_after(mut self) -> Self {
        self.curve = Curve::StepAfter;
        self
    }

    pub fn dot(mut self) -> Self {
        self.dot = true;
        self
    }

    pub fn tick_margin(mut self, tick_margin: usize) -> Self {
        self.tick_margin = tick_margin;
        self
    }

    /// Show or hide the x-axis line and labels.
    ///
    /// Default is true.
    pub fn x_axis(mut self, x_axis: bool) -> Self {
        self.x_axis = x_axis;
        self
    }

    pub fn grid(mut self, grid: bool) -> Self {
        self.grid = grid;
        self
    }

    /// Pin the y axis to `min..=max` instead of fitting all lines from zero.
    ///
    /// Pin it where zero is not a meaningful baseline, such as a price line
    /// that would otherwise be pressed flat against the top. The range keeps
    /// the `y_padding` headroom above `max`, 10px by default,
    /// and all lines are clipped to the plot, so a value outside the range stops
    /// at its edge. Nothing is drawn when `min` equals `max`.
    pub fn y_domain(mut self, min: Y, max: Y) -> Self {
        self.y_domain = Some((min, max));
        self
    }

    /// Lay the x axis out for `count` evenly spaced points instead of the
    /// data's own length.
    ///
    /// The data takes the leading points in order, the i-th item on the i-th
    /// point, and the rest stay empty, as an intraday chart does before the
    /// close. The data has to be contiguous from the first point: a missing
    /// item shifts every later one a point to the left. A `count` below the
    /// data's length has no effect.
    pub fn point_count(mut self, count: usize) -> Self {
        self.point_count = Some(count);
        self
    }

    /// Show the y axis's tick labels, one at each of the `y_tick_count` ticks.
    ///
    /// Default is false.
    pub fn y_axis(mut self, y_axis: bool) -> Self {
        self.axes.y_axis = y_axis;
        self
    }

    /// Set where the y-axis tick labels sit: in a gutter left of the plot, or
    /// inside it beside their grid lines.
    ///
    /// Default is [`AxisLabelPlacement::Outside`].
    pub fn y_axis_label_placement(mut self, placement: AxisLabelPlacement) -> Self {
        self.axes.y_axis_label_placement = placement;
        self
    }

    /// Set how many ticks the y axis carries, evenly spaced from the baseline
    /// to the top edge with both ends included.
    ///
    /// The ticks place the horizontal grid lines and the tick labels, and each
    /// label reads the value the scale puts at its height. Values below 2 are
    /// raised to 2.
    ///
    /// Default is 5.
    pub fn y_tick_count(mut self, count: usize) -> Self {
        self.axes.y_tick_count = count.max(2);
        self
    }

    /// Set the text of each y-axis tick label from the value at its tick.
    pub fn y_tick_format<S>(mut self, format: impl Fn(f64) -> S + 'static) -> Self
    where
        S: Into<SharedString> + 'static,
    {
        self.axes.y_tick_format = Some(Rc::new(move |value| format(value).into()));
        self
    }

    /// Label `count` of the x values, spread evenly from the first to the
    /// last, instead of every `tick_margin`-th.
    ///
    /// With [`Self::point_count`] set, the labels spread over all the points the
    /// axis is laid out for, so they keep their places as the data grows; one
    /// that falls past the data is not drawn yet.
    pub fn x_tick_count(mut self, count: usize) -> Self {
        self.axes.x_tick_count = Some(count);
        self
    }

    /// Divide the plot into `count` columns with vertical grid lines, the first
    /// on its left edge.
    ///
    /// Default is 0, no vertical lines.
    pub fn grid_columns(mut self, count: usize) -> Self {
        self.axes.grid_columns = count;
        self
    }

    /// Draw the grid dashed or solid.
    ///
    /// Default is true.
    pub fn grid_dashed(mut self, dashed: bool) -> Self {
        self.axes.grid_dashed = dashed;
        self
    }

    /// Draw a dashed line across the plot at `value`, such as a previous close.
    ///
    /// Call again for more lines. A value outside the y axis is not drawn.
    pub fn reference_line(mut self, value: Y) -> Self {
        if let Some(value) = value.to_f64() {
            self.axes.reference_lines.push(value);
        }
        self
    }

    /// Set the space kept clear above the highest value and below the lowest,
    /// in pixels.
    ///
    /// Default is 10px above and none below.
    pub fn y_padding(mut self, top: f32, bottom: f32) -> Self {
        self.axes.y_padding = (top, bottom);
        self
    }

    fn value_scale(&self, height: f32) -> Option<(ScaleLinear<Y>, ValueExtent)> {
        self.x.as_ref()?;
        let y_fns: Vec<_> = self.series.iter().filter_map(|s| s.y.as_ref()).collect();
        if y_fns.is_empty() {
            return None;
        }
        Some(point_value_scale(
            self.data
                .iter()
                .flat_map(|v| y_fns.iter().map(|y_fn| y_fn(v))),
            self.y_domain,
            height,
            self.axes.y_padding,
        ))
    }

    fn scales(
        &self,
        bounds: Bounds<Pixels>,
    ) -> Option<(ScalePoint<()>, ScaleLinear<Y>, ValueExtent)> {
        let width = bounds.size.width.as_f32();
        let axis_gap = if self.x_axis { AXIS_GAP } else { 0. };
        let height = bounds.size.height.as_f32() - axis_gap;
        let (y, extent) = match &self.frame_y {
            Some((h, y, extent)) if *h == height => (y.clone(), *extent),
            _ => self.value_scale(height)?,
        };
        let len = self.data.len();
        // Only the label and tooltip need X. A zero-sized domain preserves
        // the sample count and spacing without collecting the labels.
        let x = ScalePoint::new(
            std::iter::repeat_n((), len),
            point_range(
                self.axes.plot_left(),
                width - self.axes.plot_left(),
                len,
                axis_point_count(self.point_count, len),
            ),
        );
        Some((x, y, extent))
    }

    /// The finite values of datum `d`, each with the index of its series.
    fn values_at<'a>(&'a self, d: &'a T) -> impl Iterator<Item = (usize, Y)> + 'a {
        self.series
            .iter()
            .enumerate()
            .filter_map(move |(ix, series)| Some((ix, series.y.as_ref()?(d))))
            .filter(|(_, value)| value.to_f64().is_some_and(f64::is_finite))
    }

    /// The stroke color of the series at `ix`, set or default.
    fn series_stroke(&self, ix: usize, cx: &App) -> Hsla {
        self.series[ix]
            .stroke
            .unwrap_or_else(|| series_color(ix, cx))
    }
}

/// The y position of `value` on `y`, or `None` when the value has no finite
/// position on the scale, such as a NaN or an infinity.
fn finite_tick<Y: PlotValue>(y: &ScaleLinear<Y>, value: Y) -> Option<f32> {
    y.tick(&value).filter(|tick| tick.is_finite())
}

impl<T, X, Y> Plot for LineChart<T, X, Y>
where
    X: PartialEq + Into<SharedString> + 'static,
    Y: PlotValue,
{
    fn prepaint(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        // Recompute on every prepaint, even if the bounds did not change.
        // The x scale still needs the gutter measured below.
        let axis_gap = if self.x_axis { AXIS_GAP } else { 0. };
        let height = bounds.size.height.as_f32() - axis_gap;
        self.frame_y = self
            .value_scale(height)
            .map(|(y, extent)| (height, y, extent));
        if let Some((_, _, extent)) = &self.frame_y {
            self.axes.measure_y_labels(*extent, height, window);
        }
        vec![]
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(x_fn) = self.x.as_ref() else {
            return;
        };
        let Some((x, y, extent)) = self.scales(bounds) else {
            return;
        };

        let axis_gap = if self.x_axis { AXIS_GAP } else { 0. };
        let height = bounds.size.height.as_f32() - axis_gap;

        // Draw X axis
        // The axis runs under the plot only, clear of a value-axis gutter, so
        // its labels shift back by the gutter the x scale already includes.
        let left = self.axes.plot_left();
        let axis_bounds = Bounds {
            origin: bounds.origin + point(px(left), px(0.)),
            size: Size::new(bounds.size.width - px(left), bounds.size.height),
        };
        let mut axis = PlotAxis::new().stroke(cx.theme().border);
        if self.x_axis {
            let labeled = labeled_items(
                axis_point_count(self.point_count, self.data.len()),
                self.axes.x_tick_count,
                self.tick_margin,
            );
            let labels = build_point_x_labels(
                &self.data,
                x_fn.as_ref(),
                &x,
                axis_point_count(self.point_count, self.data.len()),
                &labeled,
                cx.theme().muted_foreground,
            )
            .into_iter()
            .map(|mut label| {
                label.tick -= px(left);
                label
            });
            axis = axis.x(height).x_label(labels);
        }
        axis.paint(&axis_bounds, window, cx);

        if self.grid {
            self.axes.paint_grid(bounds, height, window, cx);
        }

        // Draw lines
        let (x, y) = (Rc::new(x), Rc::new(y));
        let lines = self.series.iter().enumerate().filter_map(|(ix, series)| {
            let y_fn = series.y.clone()?;
            let stroke = self.series_stroke(ix, cx);
            let (x, y) = (x.clone(), y.clone());
            // The x domain holds one entry per datum, so a point's x is its index's
            // tick; looking its value up in the domain would make each paint O(n^2).
            let line = Line::new()
                .data(self.data.iter().enumerate())
                .x(move |(i, _)| x.tick_at(*i))
                .y(move |(_, d)| finite_tick(&y, y_fn(d)))
                .stroke(stroke)
                .curve(self.curve)
                .stroke_width(2.);

            Some(if self.dot {
                line.dot().dot_size(8.).dot_fill(stroke)
            } else {
                line
            })
        });
        let lines: Vec<_> = lines.collect();

        let mask = self
            .y_domain
            .is_some()
            .then(|| pinned_plot_mask(bounds, height));
        // The lines draw in from the left under a mask, so their shapes, and the
        // cached paths, stay the same on every frame of the appear.
        let reveal = reveal_mask(bounds, left, self.appear.get().progress());
        window.with_content_mask(mask, |window| {
            window.with_content_mask(reveal, |window| {
                let caches = PathCaches::for_paint("line", window, cx);
                caches.update(cx, |caches, _| {
                    for (ix, line) in lines.iter().enumerate() {
                        line.paint_cached(&bounds, caches.slot(ix), window);
                    }
                });
            });
        });

        self.axes
            .paint_reference_lines(extent, bounds, height, window, cx);
        self.axes.paint_y_labels(extent, bounds, height, window, cx);
    }

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn accessibility_label(&self) -> Option<SharedString> {
        self.accessibility_label.clone()
    }

    fn interactive(&self) -> bool {
        self.interactive
    }

    fn appear(&mut self, appear: PlotAppear, _window: &mut Window, _cx: &mut App) {
        self.appear.update(appear);
    }

    fn appear_generation(&self) -> Option<u64> {
        self.appear.generation()
    }

    fn tooltip_state(
        &self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _cx: &App,
    ) -> Option<TooltipState> {
        let (x, y, _) = self.scales(bounds)?;

        // Ignore the x-axis label gutter so hovering the labels doesn't show a tooltip.
        let axis_gap = if self.x_axis { AXIS_GAP } else { 0. };
        if position.y.as_f32() > bounds.size.height.as_f32() - axis_gap
            || position.x.as_f32() < self.axes.plot_left()
        {
            return None;
        }

        let index = x.nearest_index(position.x.as_f32());
        let d = self.data.get(index)?;
        let x_tick = x.tick_at(index)?;

        // One dot per series that has a value at the hovered x.
        let dots: Vec<_> = self
            .values_at(d)
            .filter_map(|(_, value)| Some(point(px(x_tick), px(finite_tick(&y, value)?))))
            .collect();
        if dots.is_empty() {
            return None;
        }

        Some(TooltipState::new(
            index,
            point(px(x_tick), position.y),
            dots,
        ))
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let x_fn = self.x.as_ref()?;
        let d = self.data.get(state.index)?;
        let mut values: Vec<_> = self.values_at(d).collect();
        // A finite value can overflow when projected onto a pinned axis.
        // Only then do we need the scale again to pair rows with dots.
        if values.len() != state.dots.len() {
            let (_, y, _) = self.scales(bounds)?;
            values.retain(|(_, value)| finite_tick(&y, *value).is_some());
        }
        let dot_stroke = cx.theme().background;
        let color = |ix: usize| self.series_stroke(ix, cx);

        // Follow the cursor; the crosshair and dots glide to the data point.
        let tooltip = Tooltip::new(cursor, bounds.size)
            .gap(px(8.))
            // Confine the crosshair to the plot area so it doesn't cross the x-axis.
            .cross_line(
                CrossLine::new(state.cross_line)
                    .height(bounds.size.height.as_f32() - if self.x_axis { AXIS_GAP } else { 0. }),
            )
            .dots(state.dots.iter().zip(&values).map(|(dot, (ix, _))| {
                Dot::new(*dot)
                    .size(HOVER_DOT_SIZE)
                    .halo(HOVER_HALO_SIZE)
                    .stroke(dot_stroke)
                    .fill(color(*ix))
            }));

        // One row per series: swatch + label + value.
        let rows: Option<Vec<_>> = values
            .iter()
            .map(|(ix, value)| {
                let name = self.series[*ix].name.clone().unwrap_or_default();
                Some((color(*ix), name, value.to_f64()?))
            })
            .collect();

        let tooltip =
            self.tooltip_content
                .apply(tooltip, d, || Some(x_fn(d).into()), || rows, window, cx)?;

        Some(tooltip.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{Bounds, point, px, size};

    use super::LineChart;
    use crate::{
        ActiveTheme as _,
        plot::{Plot as _, scale::Scale},
    };

    #[test]
    fn test_f32_values_scale_like_f64() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(50.)));
        let chart: LineChart<(usize, f32), String, f32> =
            LineChart::new([2f32, 4.].into_iter().enumerate())
                .x(|(i, _)| i.to_string())
                .y(|(_, v)| *v)
                .x_axis(false);
        let (_, y, _) = chart.scales(bounds).unwrap();
        let y64 = LineChart::new([2f64, 4.].into_iter().enumerate())
            .x(|(i, _): &(usize, f64)| i.to_string())
            .y(|(_, v)| *v)
            .x_axis(false)
            .scales(bounds)
            .unwrap()
            .1;
        assert_eq!(y.tick(&4.), y64.tick(&4.));
        assert_eq!(y.tick(&0.), y64.tick(&0.));
    }

    fn bounds() -> Bounds<gpui::Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(100.), px(50.)))
    }

    #[gpui::test]
    fn prepaint_refreshes_the_y_scale_even_at_the_same_height(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let reads = Rc::new(Cell::new(0));
        let mut chart = LineChart::new([1., 2., f64::NAN])
            .x(|_| "same")
            .y({
                let reads = reads.clone();
                move |v| {
                    reads.set(reads.get() + 1);
                    *v
                }
            })
            .x_axis(false)
            .y_padding(0., 0.);

        cx.add_empty_window().update(|window, cx| {
            chart.prepaint(bounds(), window, cx);
            assert_eq!(chart.scales(bounds()).unwrap().1.tick(&2.), Some(0.));
            assert_eq!(reads.get(), 3);

            chart.data[1] = 4.;
            chart.prepaint(bounds(), window, cx);
            assert_eq!(chart.scales(bounds()).unwrap().1.tick(&2.), Some(25.));
            assert_eq!(reads.get(), 6);

            let mut taller = bounds();
            taller.size.height = px(100.);
            assert_eq!(chart.scales(taller).unwrap().1.tick(&2.), Some(50.));
        });
    }

    #[test]
    fn positions_keep_duplicate_labels_separate_without_reading_them() {
        let reads = Rc::new(Cell::new(0));
        let chart = LineChart::new([1., 2., 3.])
            .x({
                let reads = reads.clone();
                move |_| {
                    reads.set(reads.get() + 1);
                    "same"
                }
            })
            .y(|v| *v)
            .point_count(5)
            .y_domain(0., 4.)
            .x_axis(false)
            .y_padding(0., 0.);
        let (x, y, _) = chart.scales(bounds()).unwrap();
        assert_eq!(x.tick_at(2), Some(50.));
        assert_eq!(x.nearest_index(25.), 1);
        assert_eq!(x.tick_at(3), None);
        assert_eq!(y.tick(&2.), Some(25.));
        assert_eq!(reads.get(), 0);

        let single = LineChart::new([1.]).x(|_| "one").y(|v| *v);
        let (x, _, _) = single.scales(bounds()).unwrap();
        assert_eq!(x.tick_at(0), Some(50.));
        assert_eq!(x.nearest_index(99.), 0);
    }

    #[test]
    fn every_series_fits_the_scales() {
        let chart = LineChart::new([(1., 40.), (-5., 2.)])
            .x(|d| d.0.to_string())
            .y(|d| d.0)
            .y(|d| d.1)
            .x_axis(false)
            .y_padding(0., 0.);
        let (_, y, _) = chart.scales(bounds()).unwrap();
        assert_eq!(y.tick(&40.), Some(0.));
        assert_eq!(y.tick(&-5.), Some(50.));
    }

    #[gpui::test]
    fn settings_belong_to_the_series_before_them(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (red, blue) = (gpui::red(), gpui::blue());
        let chart = LineChart::<f64, String, f64>::new([1.])
            .stroke(red)
            .y(|v| *v)
            .name("a")
            .y(|v| *v)
            .y(|v| *v)
            .name("c")
            .stroke(red)
            .stroke(blue);
        let names: Vec<_> = chart.series.iter().map(|s| s.name.clone()).collect();
        assert_eq!(names, [Some("a".into()), None, Some("c".into())]);
        cx.update(|cx| {
            let strokes = [0, 1, 2].map(|ix| chart.series_stroke(ix, cx));
            assert_eq!(strokes, [red, cx.theme().chart_4, blue]);
        });
    }

    #[test]
    fn a_series_without_a_value_has_no_point() {
        let data = [(1., f64::NAN, 3.)];
        let chart = LineChart::new(data)
            .x(|d| d.0.to_string())
            .y(|d| d.0)
            .y(|d| d.1)
            .y(|d| d.2);
        let values: Vec<_> = chart.values_at(&data[0]).collect();
        assert_eq!(values, [(0, 1.), (2, 3.)]);
    }

    #[gpui::test]
    fn tooltip_rows_match_the_dots_when_a_position_overflows(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let rows = Rc::new(std::cell::RefCell::new(Vec::new()));
        let chart = LineChart::new([0, 1])
            .x(|d| d.to_string())
            .y(|_| f64::MAX)
            .y(|_| 0.5)
            .y_domain(0., 1.)
            .tooltip_value({
                let rows = rows.clone();
                move |_, value| {
                    rows.borrow_mut().push(value);
                    value.to_string().into()
                }
            });

        cx.add_empty_window().update(|window, cx| {
            let at = point(px(50.), px(10.));
            let state = chart.tooltip_state(at, bounds(), cx).unwrap();
            assert_eq!(state.dots.len(), 1);
            assert!(chart.tooltip(&state, at, bounds(), window, cx).is_some());
            assert_eq!(*rows.borrow(), [0.5]);
        });
    }

    /// Hovering paints a tooltip every frame, which reads its own datum only.
    #[gpui::test]
    fn the_tooltip_does_not_walk_the_data(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let reads = Rc::new(Cell::new(0));
        let chart = LineChart::new(0..100).x(|d: &usize| d.to_string()).y({
            let reads = reads.clone();
            move |d| {
                reads.set(reads.get() + 1);
                *d as f64
            }
        });
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let at = point(px(50.), px(10.));
            let state = chart.tooltip_state(at, bounds(), cx).unwrap();
            assert_eq!(state.dots.len(), 1);
            reads.set(0);
            assert!(chart.tooltip(&state, at, bounds(), window, cx).is_some());
            assert_eq!(reads.get(), 1);
        });
    }

    /// A NaN or infinite value has no finite position on the scale: it is
    /// skipped instead of breaking the line's path.
    #[test]
    fn a_non_finite_value_has_no_position() {
        use crate::plot::scale::ScaleLinear;

        use super::finite_tick;

        let y = ScaleLinear::new([0., 20.], [100., 0.]);
        assert_eq!(finite_tick(&y, 10.), Some(50.));
        assert_eq!(finite_tick(&y, f64::NAN), None);
        assert_eq!(finite_tick(&y, f64::INFINITY), None);
        assert_eq!(finite_tick(&y, f64::NEG_INFINITY), None);
    }
}
