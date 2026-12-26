use std::{hash::Hash, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, ElementId, Hsla, IntoElement, Pixels, Point, SharedString, TextAlign,
    Window, fill, point, px, size,
};
use gpui_component_macros::IntoPlot;

use crate::{
    ActiveTheme,
    plot::{
        AxisText, Plot, PlotAppear, PlotAxis,
        scale::{PlotValue, Scale, ScaleLinear},
        tooltip::{CrossLine, Dot, Tooltip, TooltipState},
    },
};

use super::{
    AXIS_GAP, ChartAppear, HOVER_DOT_SIZE, HOVER_HALO_SIZE, PointAxes, TickFormat, TooltipContent,
    ValueExtent, bar_chart::nice_extent, caller_id, format_tick, point_value_scale,
};

/// How many ticks each axis carries, evenly spaced with both ends included.
const TICK_COUNT: usize = 5;

/// The scale points are placed by along one axis, and the extent its tick labels
/// read.
type AxisScale = (ScaleLinear<f64>, ValueExtent);

/// One series of a [`ScatterChart`].
struct ScatterSeries<T, Y> {
    y: Rc<dyn Fn(&T) -> Y>,
    fill: Option<Hsla>,
    name: SharedString,
}

/// A scatter chart.
///
/// Each datum is a point placed by two numbers, one along each axis, which
/// shows how the two relate. With several series, a datum has a point in each.
#[derive(IntoPlot)]
pub struct ScatterChart<T, X, Y>
where
    T: 'static,
    X: PlotValue,
    Y: PlotValue,
{
    data: Vec<T>,
    x: Option<Rc<dyn Fn(&T) -> X>>,
    series: Vec<ScatterSeries<T, Y>>,
    dot_size: Pixels,
    x_axis: bool,
    grid: bool,
    x_domain: Option<(f64, f64)>,
    y_domain: Option<(f64, f64)>,
    x_tick_format: Option<TickFormat>,
    axes: PointAxes,
    tooltip_content: TooltipContent<T>,
    id: ElementId,
    accessibility_label: Option<SharedString>,
    interactive: bool,
    appear: ChartAppear,
}

impl<T, X, Y> ScatterChart<T, X, Y>
where
    X: PlotValue,
    Y: PlotValue,
{
    #[track_caller]
    pub fn new<I>(data: I) -> Self
    where
        I: IntoIterator<Item = T>,
    {
        Self {
            data: data.into_iter().collect(),
            x: None,
            series: vec![],
            dot_size: HOVER_DOT_SIZE,
            x_axis: true,
            grid: true,
            x_domain: None,
            y_domain: None,
            x_tick_format: None,
            axes: PointAxes {
                y_tick_count: TICK_COUNT,
                // A vertical grid line at every x tick but the last, which is
                // the plot's right edge.
                grid_columns: TICK_COUNT - 1,
                ..PointAxes::default()
            },
            tooltip_content: TooltipContent::default(),
            id: caller_id(),
            accessibility_label: None,
            interactive: true,
            appear: ChartAppear::default(),
        }
    }

    /// Name this chart's [`ElementId`], replacing the default taken from the
    /// construction site.
    ///
    /// Pass one where a single construction site renders several of these
    /// charts as siblings: they share the default id, and with it one hover
    /// state. The id must be unique among those siblings.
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
    /// The layer is the hitbox under the cursor and what it drives: a crosshair
    /// and a halo mark the point under the cursor, and a tooltip shows its
    /// values. Turn it off for a chart that only decorates, or one an element
    /// above it wants the cursor for: without a hitbox it neither answers the
    /// mouse nor takes the hover from what sits over it.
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

    /// Set the value that places each datum along the x axis.
    ///
    /// A datum whose x is not finite draws no point.
    pub fn x(mut self, x: impl Fn(&T) -> X + 'static) -> Self {
        self.x = Some(Rc::new(x));
        self
    }

    /// Add a series, with the value that places each datum along the y axis.
    ///
    /// The series has no point for a datum whose value is not finite, so return
    /// a NaN for one that belongs to another series.
    pub fn y(mut self, y: impl Fn(&T) -> Y + 'static) -> Self {
        self.series.push(ScatterSeries {
            y: Rc::new(y),
            fill: None,
            name: SharedString::default(),
        });
        self
    }

    /// Set the color of the most recently added series.
    ///
    /// Call after the matching [`ScatterChart::y`]; before any series it does
    /// nothing. The series take the theme's chart colors in turn by default,
    /// starting with `chart_2`.
    pub fn fill(mut self, fill: impl Into<Hsla>) -> Self {
        if let Some(series) = self.series.last_mut() {
            series.fill = Some(fill.into());
        }
        self
    }

    /// Set the name of the most recently added series, shown in its tooltip row.
    ///
    /// Call after the matching [`ScatterChart::y`] (e.g. `.y(..).fill(..).name("Desktop")`);
    /// before any series it does nothing.
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        if let Some(series) = self.series.last_mut() {
            series.name = name.into();
        }
        self
    }

    /// Set the diameter of the dots, in pixels.
    ///
    /// Default is 8px.
    pub fn dot_size(mut self, dot_size: impl Into<Pixels>) -> Self {
        self.dot_size = dot_size.into();
        self
    }

    /// Set the hover tooltip's title for a datum, instead of its x value.
    pub fn tooltip_title(mut self, title: impl Fn(&T) -> SharedString + 'static) -> Self {
        self.tooltip_content.set_title(title);
        self
    }

    /// Set the text of each tooltip row's value; the raw number by default.
    ///
    /// The closure receives the datum, the series' index in the order `y` added
    /// them, and the value the row reads.
    pub fn tooltip_value(
        mut self,
        value: impl Fn(&T, usize, f64) -> SharedString + 'static,
    ) -> Self {
        self.tooltip_content.set_value(value);
        self
    }

    /// Show or hide the x-axis line and labels.
    ///
    /// Default is true.
    pub fn x_axis(mut self, x_axis: bool) -> Self {
        self.x_axis = x_axis;
        self
    }

    /// Show the y axis's tick labels, in a gutter left of the plot.
    ///
    /// Default is false.
    pub fn y_axis(mut self, y_axis: bool) -> Self {
        self.axes.y_axis = y_axis;
        self
    }

    pub fn grid(mut self, grid: bool) -> Self {
        self.grid = grid;
        self
    }

    /// Pin the x axis to `min..=max` instead of fitting the points from zero.
    ///
    /// Pin it where zero is not a meaningful start, such as a height or a year
    /// that would otherwise press every point against the right edge. A point
    /// outside the range is not drawn, and nothing is unless `min` is below
    /// `max`.
    pub fn x_domain(mut self, min: X, max: X) -> Self {
        self.x_domain = min.to_f64().zip(max.to_f64());
        self
    }

    /// Pin the y axis to `min..=max` instead of fitting the points from zero.
    ///
    /// A point outside the range is not drawn, and nothing is unless `min` is
    /// below `max`.
    pub fn y_domain(mut self, min: Y, max: Y) -> Self {
        self.y_domain = min.to_f64().zip(max.to_f64());
        self
    }

    /// Set the text of each x-axis tick label from the value at its tick.
    pub fn x_tick_format<S>(mut self, format: impl Fn(f64) -> S + 'static) -> Self
    where
        S: Into<SharedString> + 'static,
    {
        self.x_tick_format = Some(Rc::new(move |value| format(value).into()));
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

    /// The points datum `d` draws, as `(series index, x, y)`.
    ///
    /// The scales, `paint` and the tooltip all read the data through this, so a
    /// point left out — one that is not finite, or outside a pinned axis — has
    /// no part in any of them.
    fn points<'a>(&'a self, d: &'a T) -> impl Iterator<Item = (usize, f64, f64)> + 'a {
        let x = self
            .x
            .as_ref()
            .and_then(|x_fn| drawn_value(x_fn(d), self.x_domain));
        self.series
            .iter()
            .enumerate()
            .filter_map(move |(ix, series)| {
                Some((ix, x?, drawn_value((series.y)(d), self.y_domain)?))
            })
    }

    /// The height of the plot area, above the x-axis labels.
    fn plot_height(&self, bounds: Bounds<Pixels>) -> f32 {
        let axis_gap = if self.x_axis { AXIS_GAP } else { 0. };
        bounds.size.height.as_f32() - axis_gap
    }

    /// Build the x and y scales for the given bounds.
    ///
    /// Shared by `paint` and `tooltip_state` so the two stay in sync. Returns `None` when there
    /// is no x accessor or no series.
    fn scales(&self, bounds: Bounds<Pixels>) -> Option<(AxisScale, AxisScale)> {
        if self.x.is_none() || self.series.is_empty() {
            return None;
        }

        let points = || self.data.iter().flat_map(|d| self.points(d));
        let x_domain = axis_domain(self.x_domain, points().map(|(_, x, _)| x));
        let y_domain = axis_domain(self.y_domain, points().map(|(_, _, y)| y));

        // `point_value_scale` runs from its height to its top padding: for the
        // x axis, from the left edge of the plot to the right one.
        let right = bounds.size.width.as_f32();
        let x = point_value_scale([], Some(x_domain), self.axes.plot_left(), (right, 0.));
        let y = point_value_scale([], Some(y_domain), self.plot_height(bounds), (0., 0.));
        Some((x, y))
    }

    /// The x tick labels across a plot `width` wide, each reading the value the
    /// scale puts at its tick. The outer two stay inside the plot.
    fn x_labels(&self, extent: ValueExtent, width: f32, color: Hsla) -> Vec<AxisText> {
        let left = self.axes.plot_left();
        (0..TICK_COUNT)
            .map(|ix| {
                let tick = width * ix as f32 / (TICK_COUNT - 1) as f32;
                let value = extent.value_at(left + tick);
                let text = match self.x_tick_format.as_ref() {
                    Some(format) => format(value),
                    None => format_tick(value),
                };
                let align = match ix {
                    0 => TextAlign::Left,
                    ix if ix == TICK_COUNT - 1 => TextAlign::Right,
                    _ => TextAlign::Center,
                };
                AxisText::new(text, tick, color).align(align)
            })
            .collect()
    }

    /// The color of the series at the given index, set or default.
    fn series_fill(&self, ix: usize, cx: &App) -> Hsla {
        let theme = cx.theme();
        // From the `chart_2` a chart's only series has. The chart colors are
        // often one ramp, so the order keeps its neighboring steps apart.
        let palette = [
            theme.chart_2,
            theme.chart_4,
            theme.chart_1,
            theme.chart_5,
            theme.chart_3,
        ];
        self.series[ix].fill.unwrap_or(palette[ix % palette.len()])
    }

    /// The diameter of the halo around the hovered dot, as far past its edge as
    /// in the other charts. The cursor is on a point anywhere within it.
    fn halo_size(&self) -> Pixels {
        self.dot_size + HOVER_HALO_SIZE - HOVER_DOT_SIZE
    }
}

/// `value` as the number a point is placed by, or `None` when it has no place on
/// the axis: it is not finite, or outside the pinned `domain`.
fn drawn_value(value: impl PlotValue, domain: Option<(f64, f64)>) -> Option<f64> {
    value.to_f64().filter(|value| {
        value.is_finite() && domain.is_none_or(|(min, max)| (min..=max).contains(value))
    })
}

/// The range an axis spans: the pinned `domain`, or `values` fitted from zero and
/// widened to round ticks.
fn axis_domain(domain: Option<(f64, f64)>, values: impl Iterator<Item = f64>) -> (f64, f64) {
    domain.unwrap_or_else(|| {
        let (lo, hi) = values.fold((0f64, 0f64), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let (lo, hi) = nice_extent(lo as f32, hi as f32, TICK_COUNT);
        (lo as f64, hi as f64)
    })
}

/// Where the scales put a point, or `None` when an axis has no extent.
fn position(
    x: &ScaleLinear<f64>,
    y: &ScaleLinear<f64>,
    (_, x_value, y_value): (usize, f64, f64),
) -> Option<Point<Pixels>> {
    Some(point(px(x.tick(&x_value)?), px(y.tick(&y_value)?)))
}

impl<T, X, Y> Plot for ScatterChart<T, X, Y>
where
    X: PlotValue,
    Y: PlotValue,
{
    fn prepaint(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        // The y labels' gutter is measured before the x scale is laid out past it.
        if let Some((_, (_, extent))) = self.scales(bounds) {
            let height = self.plot_height(bounds);
            self.axes.measure_y_labels(extent, height, window);
        }
        vec![]
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(((x, x_extent), (y, y_extent))) = self.scales(bounds) else {
            return;
        };

        let height = self.plot_height(bounds);
        let plot = self.axes.plot_bounds(bounds, height);

        // Draw X axis
        let mut axis = PlotAxis::new().stroke(cx.theme().border);
        if self.x_axis {
            axis = axis.x(height).x_label(self.x_labels(
                x_extent,
                plot.size.width.as_f32(),
                cx.theme().muted_foreground,
            ));
        }
        axis.paint(&plot, window, cx);

        if self.grid {
            self.axes.paint_grid(bounds, height, window, cx);
        }

        // Draw the dots, which grow in place as the chart appears.
        let dot_size = self.dot_size * self.appear.get().progress();
        for d in &self.data {
            for point in self.points(d) {
                let Some(center) = position(&x, &y, point) else {
                    continue;
                };
                let dot = Bounds::centered_at(bounds.origin + center, size(dot_size, dot_size));
                let color = self.series_fill(point.0, cx);
                window.paint_quad(fill(dot, color).corner_radii(dot_size / 2.));
            }
        }

        self.axes
            .paint_y_labels(y_extent, bounds, height, window, cx);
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
        let ((x, _), (y, _)) = self.scales(bounds)?;
        let place = |point| self::position(&x, &y, point);

        // The nearest point within reach; of several in one place the last,
        // which is painted on top.
        let mut reach = (self.halo_size() / 2.).as_f32() as f64;
        let mut hovered = None;
        for (index, d) in self.data.iter().enumerate() {
            for center in self.points(d).filter_map(place) {
                let distance = (center - position).magnitude();
                if distance <= reach {
                    reach = distance;
                    hovered = Some((index, center));
                }
            }
        }
        let (index, center) = hovered?;

        // One dot per series with a point at the hovered datum.
        let dots = self.points(&self.data[index]).filter_map(place).collect();
        Some(TooltipState::new(index, center, dots))
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let d = self.data.get(state.index)?;
        let points: Vec<_> = self.points(d).collect();
        let (_, x_value, _) = *points.first()?;

        // Follow the cursor; the crosshair and dots glide to the data point.
        let plot = self.axes.plot_bounds(bounds, self.plot_height(bounds));
        let tooltip = Tooltip::new(cursor, bounds.size)
            .gap(px(8.))
            // Confine the crosshair to the plot area so it doesn't cross the axis labels.
            .cross_line(
                CrossLine::new(state.cross_line)
                    .both()
                    .height(plot.size.height.as_f32())
                    .h_span(self.axes.plot_left(), plot.size.width.as_f32()),
            )
            .dots(state.dots.iter().zip(&points).map(|(center, (ix, ..))| {
                Dot::new(*center)
                    // The stroke rings the dot painted underneath, covering it.
                    .size(self.dot_size + px(2.))
                    .halo(self.halo_size())
                    .stroke(cx.theme().background)
                    .fill(self.series_fill(*ix, cx))
            }));

        // The title alone: a series without a point has no row, and the rows
        // after it keep their series' index.
        let mut tooltip = self.tooltip_content.apply(
            tooltip,
            d,
            || Some(format!("{x_value}").into()),
            || Some([]),
            window,
            cx,
        )?;
        for (ix, _, y_value) in points {
            let row = (
                self.series_fill(ix, cx),
                self.series[ix].name.clone(),
                y_value,
            );
            tooltip = self.tooltip_content.row(tooltip, d, ix, row);
        }

        Some(tooltip.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{Context, Render, TestAppContext, VisualTestContext};

    use super::*;

    type Chart = ScatterChart<(f64, f64), f64, f64>;

    /// A 100x100 plot, once the x axis is off.
    fn bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)))
    }

    fn chart(data: impl IntoIterator<Item = (f64, f64)>) -> Chart {
        ScatterChart::new(data).x(|d| d.0).y(|d| d.1).x_axis(false)
    }

    /// Where every point is drawn in [`bounds`].
    fn drawn(chart: &Chart) -> Vec<(f32, f32)> {
        let ((x, _), (y, _)) = chart.scales(bounds()).unwrap();
        chart
            .data
            .iter()
            .flat_map(|d| chart.points(d))
            .filter_map(|point| position(&x, &y, point))
            .map(|at| (at.x.as_f32(), at.y.as_f32()))
            .collect()
    }

    #[gpui::test]
    fn test_scatter_chart_builder(_cx: &mut TestAppContext) {
        let chart: Chart = ScatterChart::new([(1., 2.)])
            .x(|d| d.0)
            .y(|d| d.1)
            .fill(gpui::red())
            .name("Desktop")
            .y(|d| d.1 * 2.)
            .name("Mobile")
            .dot_size(px(12.))
            .x_axis(false)
            .y_axis(true)
            .grid(false)
            .x_domain(0., 10.)
            .y_domain(-5., 5.)
            .x_tick_format(|v| format!("{v}ms"))
            .y_tick_format(|v| format!("{v}%"))
            .tooltip_title(|d| format!("#{}", d.0).into())
            .tooltip_value(|_, ix, v| format!("{ix}: {v}").into())
            .accessibility_label("Latency by load")
            .interactive(false)
            .id("scatter");

        let series: Vec<_> = chart
            .series
            .iter()
            .map(|series| (series.name.as_ref(), series.fill))
            .collect();
        assert_eq!(series, [("Desktop", Some(gpui::red())), ("Mobile", None)]);
        assert_eq!(chart.dot_size, px(12.));
        assert!(!chart.x_axis && chart.axes.y_axis && !chart.grid);
        assert_eq!(chart.x_domain, Some((0., 10.)));
        assert_eq!(chart.y_domain, Some((-5., 5.)));
        assert_eq!((chart.x_tick_format.as_ref().unwrap())(1.), "1ms");
        assert_eq!((chart.axes.y_tick_format.as_ref().unwrap())(1.), "1%");
        assert_eq!(chart.accessibility_label, Some("Latency by load".into()));
        assert!(!chart.interactive);
        assert_eq!(chart.id, ElementId::Name("scatter".into()));
    }

    /// Both axes run from zero to a round number past the data, so the ticks
    /// between them read round numbers too.
    #[test]
    fn both_axes_fit_the_points_from_zero_to_a_round_number() {
        let chart = chart([(87., 1_500.), (50., 500.)]);
        assert_eq!(drawn(&chart), [(87., 25.), (50., 75.)]);

        let ((_, x), (_, y)) = chart.scales(bounds()).unwrap();
        let labels = |extent: ValueExtent| [0., 25., 100.].map(|at| extent.value_at(at));
        assert_eq!(labels(x), [0., 25., 100.]);
        assert_eq!(labels(y), [2_000., 1_500., 0.]);
        let texts: Vec<_> = chart
            .x_labels(x, 100., Hsla::default())
            .into_iter()
            .map(|label| (label.text.to_string(), label.tick, label.align))
            .collect();
        assert_eq!(
            texts,
            [
                ("0".to_string(), px(0.), TextAlign::Left),
                ("25".to_string(), px(25.), TextAlign::Center),
                ("50".to_string(), px(50.), TextAlign::Center),
                ("75".to_string(), px(75.), TextAlign::Center),
                ("100".to_string(), px(100.), TextAlign::Right),
            ]
        );
    }

    #[test]
    fn values_on_both_sides_of_zero_keep_their_side() {
        let chart = chart([(-20., -1.), (20., 1.)]);
        assert_eq!(drawn(&chart), [(0., 100.), (100., 0.)]);
    }

    /// A pinned range drops what is outside it, and the other axis fits only the
    /// points that are left.
    #[test]
    fn a_pinned_axis_leaves_out_the_points_outside_it() {
        let data = [(149., 9_000.), (150., 0.), (175., 1.), (200., 4.)];
        let chart = chart(data).x_domain(150., 200.);
        assert_eq!(drawn(&chart), [(0., 100.), (50., 75.), (100., 0.)]);

        let chart = chart.y_domain(0., 2.);
        assert_eq!(drawn(&chart), [(0., 100.), (50., 50.)]);

        assert!(drawn(&chart.x_domain(175., 175.)).is_empty());
    }

    /// The y-axis labels take a gutter off the plot, and the x scale starts past it.
    #[test]
    fn the_x_scale_starts_past_the_y_axis_gutter() {
        let mut chart = chart([(0., 0.), (100., 100.)]).y_axis(true);
        chart.axes.y_label_gap = 40.;
        assert_eq!(drawn(&chart), [(40., 100.), (100., 0.)]);
    }

    /// A lone point has no spread to fit, least of all one at the origin.
    #[test]
    fn one_point_is_drawn_wherever_it_is() {
        assert_eq!(drawn(&chart([(4., 8.)])), [(100., 0.)]);
        assert_eq!(drawn(&chart([(0., 0.)])), [(0., 100.)]);
        assert_eq!(drawn(&chart([(0., 8.)])), [(0., 0.)]);
        assert_eq!(drawn(&chart([(-4., -8.)])), [(0., 100.)]);
    }

    /// A NaN or an infinity on either axis has no place on the chart: its point
    /// is left out whole, and its other value does not stretch the other axis.
    #[test]
    fn values_that_are_not_finite_are_left_out() {
        let chart = chart([
            (f64::NAN, 9_000.),
            (50., 50.),
            (9_000., f64::NAN),
            (f64::INFINITY, 9_000.),
            (100., 100.),
            (9_000., f64::NEG_INFINITY),
        ]);
        assert_eq!(drawn(&chart), [(50., 50.), (100., 0.)]);
    }

    /// Hover takes the nearest point on the plane, not the nearest x, and only
    /// from within its halo.
    #[gpui::test]
    fn hover_finds_the_nearest_point_within_reach(cx: &mut TestAppContext) {
        let chart = chart([(50., 0.), (50., 100.), (56.25, 100.), (100., 50.)]);
        let hovered = |x: f32, y: f32| {
            cx.update(|cx| chart.tooltip_state(point(px(x), px(y)), bounds(), cx))
                .map(|state| (state.index, state.dots))
        };

        assert_eq!(hovered(50., 96.), Some((0, vec![point(px(50.), px(100.))])));
        assert_eq!(hovered(51., 2.), Some((1, vec![point(px(50.), px(0.))])));
        assert_eq!(hovered(55., 2.), Some((2, vec![point(px(56.25), px(0.))])));
        // The reach is the halo's radius, 10px around the default dot.
        assert_eq!(hovered(90., 50.).map(|(ix, _)| ix), Some(3));
        assert_eq!(hovered(89., 50.), None);
        assert_eq!(hovered(50., 50.), None);
    }

    /// A larger dot answers the cursor over all of itself.
    #[gpui::test]
    fn the_reach_grows_with_the_dot(cx: &mut TestAppContext) {
        let chart = chart([(50., 50.), (100., 100.)]).dot_size(px(40.));
        cx.update(|cx| {
            let state = chart.tooltip_state(point(px(31.), px(50.)), bounds(), cx);
            assert_eq!(state.map(|state| state.index), Some(0));
        });
    }

    /// Of two points in one place, the one drawn last is the one on top.
    #[gpui::test]
    fn hover_takes_the_point_on_top(cx: &mut TestAppContext) {
        let chart = chart([(50., 50.), (50., 50.), (100., 100.)]);
        cx.update(|cx| {
            let state = chart.tooltip_state(point(px(50.), px(50.)), bounds(), cx);
            assert_eq!(state.map(|state| state.index), Some(1));
        });
    }

    /// A series without a point for the hovered datum has neither a dot nor a
    /// row, and the series after it keeps its own index, color and name.
    #[gpui::test]
    fn a_missing_point_keeps_the_next_series_index(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        let rows = Rc::new(RefCell::new(Vec::new()));
        let seen = rows.clone();
        let chart = chart([(50., f64::NAN), (100., 100.)])
            .y(|d| d.0)
            .tooltip_value(move |_, ix, value| {
                seen.borrow_mut().push((ix, value));
                value.to_string().into()
            });
        cx.update(|window, cx| {
            let cursor = point(px(50.), px(50.));
            let state = chart.tooltip_state(cursor, bounds(), cx).unwrap();
            assert_eq!((state.index, state.dots.len()), (0, 1));
            chart
                .tooltip(&state, cursor, bounds(), window, cx)
                .expect("the second series has a point");
        });
        assert_eq!(*rows.borrow(), [(1, 50.)]);
    }

    /// Two series left to their defaults can be told apart, and the first looks
    /// like the only series of the other charts.
    #[gpui::test]
    fn series_take_the_theme_colors_in_turn(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            let chart = (0..5).fold(chart([]), |chart, _| chart.y(|d| d.1));
            let colors: Vec<_> = (0..6).map(|ix| chart.series_fill(ix, cx)).collect();
            assert_eq!(colors[0], cx.theme().chart_2);
            assert_eq!(colors[5], colors[0]);
            let distinct = colors[..5]
                .iter()
                .enumerate()
                .all(|(ix, color)| !colors[..ix].contains(color));
            assert!(distinct, "{colors:?}");

            let chart = chart.fill(gpui::red());
            assert_eq!(chart.series_fill(5, cx), gpui::red());
            assert_eq!(chart.series_fill(4, cx), colors[4]);
        });
    }

    struct View(Rc<dyn Fn() -> Chart>);

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            (self.0)().fill(gpui::red()).appear(false)
        }
    }

    /// Paint a chart and return where its dots landed, from left to right and in
    /// unscaled pixels.
    fn painted<'a>(
        chart: impl Fn() -> Chart + 'static,
        cx: &'a mut TestAppContext,
    ) -> (Vec<Bounds<f32>>, &'a mut VisualTestContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| View(Rc::new(chart)));
        let mut dots: Vec<_> = cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            let scale = window.scale_factor();
            window
                .painted_quads()
                .iter()
                .filter(|quad| quad.background == gpui::red().into())
                .map(|quad| quad.bounds.map(|v| v.0 / scale))
                .collect()
        });
        // GPUI records a rounded quad in parts, each with the bounds of the whole,
        // and quads that do not overlap in any order.
        dots.sort_by(|a, b| a.origin.x.total_cmp(&b.origin.x));
        dots.dedup();
        (dots, cx)
    }

    /// Each point is one dot, centered on where the scales put it.
    #[gpui::test]
    fn dots_are_painted_on_their_points(cx: &mut TestAppContext) {
        let data = [(0., 0.), (50., 100.), (f64::NAN, 1.), (100., 50.)];
        let (dots, cx) = painted(move || chart(data).dot_size(px(10.)), cx);
        let view = cx.update(|window, _| window.viewport_size());
        let (width, height) = (view.width.as_f32(), view.height.as_f32());

        let centers: Vec<_> = dots.iter().map(|dot| dot.center()).collect();
        assert_eq!(
            centers,
            [
                point(0., height),
                point(width / 2., 0.),
                point(width, height / 2.)
            ]
        );
        assert!(dots.iter().all(|dot| dot.size == size(10., 10.)));
    }

    /// Nothing to draw is not an error: the axes are painted, and no tooltip
    /// opens over them.
    #[gpui::test]
    fn a_chart_without_points_paints_no_dots(cx: &mut TestAppContext) {
        let empty = || chart([]).x_axis(true).y_axis(true);
        let (dots, cx) = painted(empty, cx);
        assert!(dots.is_empty());
        cx.update(|_, cx| {
            let state = empty().tooltip_state(point(px(50.), px(50.)), bounds(), cx);
            assert!(state.is_none());
        });

        // Neither an x nor a series is set.
        let unset: Chart = ScatterChart::new([(1., 1.)]);
        assert!(unset.scales(bounds()).is_none());
    }
}
