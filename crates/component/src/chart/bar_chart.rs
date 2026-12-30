use std::{cell::OnceCell, hash::Hash, ops::RangeInclusive, rc::Rc};

use gpui::{
    AnyElement, App, Background, Bounds, Corners, ElementId, Hsla, IntoElement, LinearColorStop,
    Pixels, Point, SharedString, Size, TextAlign, Window, linear_gradient, point, px,
};
use gpui_component_macros::IntoPlot;

use crate::{
    ActiveTheme,
    badge::readable_color_on,
    plot::{
        AxisLabelPlacement, AxisLabelSide, AxisText, Grid, Plot, PlotAppear, PlotAxis, PlotLabel,
        label::{TEXT_GAP, TEXT_HEIGHT, TEXT_SIZE, Text, measure_text_width},
        scale::{PlotValue, Scale, ScaleBand, ScaleLinear},
        shape::{Bar, BarAlignment},
        tooltip::{CrossLine, PlotHover, Tooltip, TooltipState},
    },
};

use super::{
    AXIS_GAP, ChartAppear, MAX_BAND_WIDTH, TickFormat, TooltipContent, VALUE_AXIS_GAP,
    build_band_labels, caller_id, format_tick, hovered_band, labeled_items, series_color,
    value_axis_gap,
};

/// How much the bars away from the hovered one fade, as a share of their opacity.
const HOVER_DIM: f32 = 0.45;

/// The gap between the bars of a group, as a share of a bar's width.
const GROUP_GAP: f32 = 0.1;

type BarFill<T> = Rc<dyn Fn(&T, Bounds<f32>, Bounds<f32>, BarAlignment) -> Background>;
type BarGradient<T> =
    Rc<dyn Fn(&T, RangeInclusive<f32>, &dyn Fn(f32) -> f32) -> [LinearColorStop; 2]>;

/// The bars of one `value`, one per datum.
struct BarSeries<T, V> {
    value: Option<Rc<dyn Fn(&T) -> V>>,
    fill: Option<BarFill<T>>,
    fill_gradient: Option<BarGradient<T>>,
    label: Option<Rc<dyn Fn(&T) -> SharedString>>,
    label_color: Option<Rc<dyn Fn(&T) -> Hsla>>,
    name: Option<SharedString>,
}

impl<T, V> Default for BarSeries<T, V> {
    fn default() -> Self {
        Self {
            value: None,
            fill: None,
            fill_gradient: None,
            label: None,
            label_color: None,
            name: None,
        }
    }
}

/// One bar as it is laid out, in pixels relative to the chart.
struct BarRect<'a, T> {
    datum: &'a T,
    series: usize,
    /// The values the bar runs between: zero and its own, or its part of a stack.
    values: (f32, f32),
    cross: f32,
    width: f32,
    base: f32,
    end: f32,
    corner_radii: Corners<Pixels>,
}

impl<T> BarRect<'_, T> {
    /// The painted rectangle, the one `fill` receives.
    fn frame(&self, alignment: BarAlignment) -> Bounds<f32> {
        let (lo, length) = (self.base.min(self.end), (self.end - self.base).abs());
        if alignment.is_horizontal() {
            Bounds {
                origin: Point::new(lo, self.cross),
                size: Size::new(length, self.width),
            }
        } else {
            Bounds {
                origin: Point::new(self.cross, lo),
                size: Size::new(self.width, length),
            }
        }
    }
}

/// The hover a bar chart paints, sampled once per frame in [`Plot::hover`].
#[derive(Clone, Copy)]
struct BarHover {
    /// Cross-axis center of the highlight band, gliding between bars.
    center: f32,
    /// How far the hover has faded in.
    focus: f32,
}

#[derive(IntoPlot)]
pub struct BarChart<T, B, V>
where
    T: 'static,
    B: Eq + Hash + Into<SharedString> + 'static,
    V: PlotValue,
{
    data: Vec<T>,
    band: Option<Rc<dyn Fn(&T) -> B>>,
    /// Never empty: the last one takes the settings that follow its `value`.
    series: Vec<BarSeries<T, V>>,
    stacked: bool,
    tick_margin: usize,
    label_axis: bool,
    value_axis: bool,
    value_axis_label_placement: AxisLabelPlacement,
    value_tick_count: usize,
    value_tick_format: Option<TickFormat>,
    band_count: Option<usize>,
    band_tick_count: Option<usize>,
    grid: bool,
    grid_dashed: bool,
    alignment: BarAlignment,
    corner_radii: Corners<Pixels>,
    padding_inner: f32,
    padding_outer: f32,
    max_band_width: Pixels,
    min_length: f32,
    id: ElementId,
    accessibility_label: Option<SharedString>,
    interactive: bool,
    appear: ChartAppear,
    tooltip_content: TooltipContent<T>,
    /// The label gaps of horizontal bars, measured in `prepaint` for the frame,
    /// so `tooltip_state` (which has no window) can keep the hover off the labels.
    horizontal_gaps: (f32, f32),
    /// What [`Self::data_extent`] found. It walks all of the data, and a frame
    /// asks for it several times.
    extent: OnceCell<(f32, f32)>,
    /// The value-axis gutter of vertical bars, measured in `prepaint`; see
    /// [`value_axis_gap`].
    value_label_gap: f32,
    hover: Option<BarHover>,
}

impl<T, B, V> BarChart<T, B, V>
where
    B: Eq + Hash + Into<SharedString> + 'static,
    V: PlotValue,
{
    #[track_caller]
    pub fn new<I>(data: I) -> Self
    where
        I: IntoIterator<Item = T>,
    {
        Self {
            data: data.into_iter().collect(),
            band: None,
            series: vec![BarSeries::default()],
            stacked: false,
            tick_margin: 1,
            label_axis: true,
            value_axis: false,
            value_axis_label_placement: AxisLabelPlacement::default(),
            value_tick_count: 5,
            value_tick_format: None,
            band_count: None,
            band_tick_count: None,
            grid: true,
            grid_dashed: true,
            alignment: BarAlignment::default(),
            corner_radii: Corners::all(px(0.)),
            padding_inner: 0.4,
            padding_outer: 0.2,
            max_band_width: px(MAX_BAND_WIDTH),
            min_length: 0.,
            id: caller_id(),
            accessibility_label: None,
            interactive: true,
            appear: ChartAppear::default(),
            tooltip_content: TooltipContent::default(),
            horizontal_gaps: (0., 0.),
            extent: OnceCell::new(),
            value_label_gap: VALUE_AXIS_GAP,
            hover: None,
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
    /// The layer is the hitbox under the cursor and what it drives: a crosshair
    /// marks the hovered band, and a tooltip shows its category and value. Turn
    /// it off for a chart that only decorates, or one an element above it wants
    /// the cursor for: without a hitbox it neither answers the mouse nor takes
    /// the hover from what sits over it.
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
    /// Call after the matching [`value`](Self::value)
    /// (e.g. `.value(..).fill(..).name("Desktop")`).
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.last_series().name = Some(name.into());
        self
    }

    /// Set the hover tooltip's title for a datum, instead of its band value.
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
    /// The highlight band and where the box sits stay the chart's, and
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

    /// Map each datum to its band-axis value (the categorical/ordinal axis).
    pub fn band(mut self, band: impl Fn(&T) -> B + 'static) -> Self {
        self.band = Some(Rc::new(band));
        self
    }

    /// Add a series: a bar per datum, as long as its numeric value along the
    /// value axis.
    ///
    /// Call again for more series, such as `.value(..).name("Desktop")` and then
    /// `.value(..).name("Mobile")`. Their bars stand side by side in each band,
    /// or on top of each other with [`stacked`](Self::stacked).
    pub fn value(mut self, value: impl Fn(&T) -> V + 'static) -> Self {
        if self.last_series().value.is_some() {
            self.series.push(BarSeries::default());
        }
        self.last_series().value = Some(Rc::new(value));
        self
    }

    /// Stack the bars of several series on top of each other, instead of
    /// standing them side by side.
    ///
    /// Negative values stack on the other side of zero.
    /// [`corner_radii`](Self::corner_radii) rounds the ends of the whole stack,
    /// and [`min_length`](Self::min_length) does not apply.
    ///
    /// Default is false.
    pub fn stacked(mut self, stacked: bool) -> Self {
        self.stacked = stacked;
        self
    }

    fn last_series(&mut self) -> &mut BarSeries<T, V> {
        self.series.last_mut().expect("never empty")
    }

    /// Set a per-datum verbatim fill for the most recently added series.
    ///
    /// Defaults to the theme chart colors, cycled per series.
    ///
    /// The closure receives:
    ///
    /// 1. the datum,
    /// 2. the **bar's bounds** in pixel space, expressed relative to the
    ///    chart's origin (i.e. the bar's painted rectangle within the chart),
    /// 3. the **chart's bounds** in pixel space with origin `(0, 0)` and size
    ///    equal to the full chart extent, and
    /// 4. the bar's [`BarAlignment`] (so callers can branch on orientation,
    ///    e.g. flip a gradient angle).
    ///
    /// Both rectangles share the same coordinate system, so callers can
    /// implement arbitrary chart-aware backgrounds — bar-local gradients,
    /// chart-wide gradients, patterns, sampled colormaps, etc. — without any
    /// help from the library.
    ///
    /// Accepts any type convertible to [`Background`]. Setting this clears any
    /// previously set [`BarChart::fill_gradient`].
    pub fn fill<Bg>(
        mut self,
        fill: impl Fn(&T, Bounds<f32>, Bounds<f32>, BarAlignment) -> Bg + 'static,
    ) -> Self
    where
        Bg: Into<Background> + 'static,
    {
        let series = self.last_series();
        series.fill = Some(Rc::new(move |t, bar_bounds, chart_bounds, alignment| {
            fill(t, bar_bounds, chart_bounds, alignment).into()
        }));
        series.fill_gradient = None;
        self
    }

    /// Set a per-datum auto-oriented linear gradient fill for the most recently
    /// added series.
    ///
    /// The closure receives the datum, the chart's full data range
    /// (`chart_range`, derived from all data values), and a `chart_to_bar`
    /// remap helper that maps a chart-value coordinate to a bar-local
    /// gradient position (where `0.0` is the bar's base and `1.0` is its tip).
    ///
    /// Use bar-local positions directly for per-bar gradients (every bar
    /// looks the same regardless of its value):
    ///
    /// ```ignore
    /// .fill_gradient(|_, _, _| [
    ///     linear_color_stop(c.opacity(0.3), 0.0),
    ///     linear_color_stop(c, 1.0),
    /// ])
    /// ```
    ///
    /// Or use `chart_to_bar` to position stops at chart-relative values, so
    /// each bar shows the slice of a chart-wide gradient corresponding to
    /// its own `[base, value]` span:
    ///
    /// ```ignore
    /// .fill_gradient(|_, chart_range, chart_to_bar| [
    ///     linear_color_stop(c.opacity(0.3), chart_to_bar(*chart_range.start())),
    ///     linear_color_stop(c,              chart_to_bar(*chart_range.end())),
    /// ])
    /// ```
    ///
    /// Stop positions returned outside `[0, 1]` are clipped to the bar; the
    /// library interpolates colors at the clip points so the on-bar gradient
    /// still matches the chart-wide one.
    ///
    /// The gradient angle is derived from [`BarAlignment`] so stop-0 is at the
    /// base and stop-1 at the tip. Setting this clears any previously set
    /// [`BarChart::fill`].
    pub fn fill_gradient(
        mut self,
        fill: impl Fn(&T, RangeInclusive<f32>, &dyn Fn(f32) -> f32) -> [LinearColorStop; 2] + 'static,
    ) -> Self {
        let series = self.last_series();
        series.fill_gradient = Some(Rc::new(fill));
        series.fill = None;
        self
    }

    pub fn tick_margin(mut self, tick_margin: usize) -> Self {
        self.tick_margin = tick_margin;
        self
    }

    /// Write a text past the end of each bar of the most recently added series.
    ///
    /// With [`stacked`](Self::stacked) it goes in the middle of the bar, and is
    /// left out where the bar is too narrow or too short for it.
    pub fn label<S>(mut self, label: impl Fn(&T) -> S + 'static) -> Self
    where
        S: Into<SharedString> + 'static,
    {
        self.last_series().label = Some(Rc::new(move |t| label(t).into()));
        self
    }

    /// Color each bar's [`label`](Self::label) text, instead of the theme's
    /// foreground, or of black or white on the bars of a stack.
    ///
    /// Takes a closure per bar, as [`fill`](Self::fill) does, so a label can
    /// follow its bar's color.
    pub fn label_color<H>(mut self, color: impl Fn(&T) -> H + 'static) -> Self
    where
        H: Into<Hsla> + 'static,
    {
        self.last_series().label_color = Some(Rc::new(move |t| color(t).into()));
        self
    }

    /// Show or hide the band-axis line and labels.
    ///
    /// Default is true.
    pub fn label_axis(mut self, label_axis: bool) -> Self {
        self.label_axis = label_axis;
        self
    }

    /// Show or hide the value-axis tick labels.
    ///
    /// Placed [`Outside`](AxisLabelPlacement::Outside), the default, the labels
    /// take a gutter along the band axis, left of vertical bars and below
    /// horizontal ones.
    ///
    /// Default is false.
    pub fn value_axis(mut self, value_axis: bool) -> Self {
        self.value_axis = value_axis;
        self
    }

    /// Set how many ticks the value axis carries, evenly spaced from the
    /// baseline to the far edge with both ends included, which drives both the
    /// grid lines and the value-axis tick labels.
    ///
    /// Unlike [`Self::tick_margin`], a stride over the band axis categories,
    /// this counts the ticks themselves. Values below 2 are raised to 2.
    ///
    /// Default is 5.
    pub fn value_tick_count(mut self, count: usize) -> Self {
        self.value_tick_count = count.max(2);
        self
    }

    /// Set where the value-axis tick labels sit: in a gutter beside the bars,
    /// or inside the plot beside their grid lines, which keeps the bars' room.
    ///
    /// Default is [`AxisLabelPlacement::Outside`].
    pub fn value_axis_label_placement(mut self, placement: AxisLabelPlacement) -> Self {
        self.value_axis_label_placement = placement;
        self
    }

    /// Set the text of each value-axis tick label from the value at its tick.
    ///
    /// Default is whole numbers bare and the rest to one decimal.
    pub fn value_tick_format<S>(mut self, format: impl Fn(f64) -> S + 'static) -> Self
    where
        S: Into<SharedString> + 'static,
    {
        self.value_tick_format = Some(Rc::new(move |value| format(value).into()));
        self
    }

    /// Lay the band axis out for `count` bands instead of the data's own
    /// length.
    ///
    /// The data takes the leading bands in order and the rest stay empty, so
    /// each bar keeps its width and place as the data grows. A `count` below
    /// the data's length has no effect.
    pub fn band_count(mut self, count: usize) -> Self {
        self.band_count = Some(count);
        self
    }

    /// Label `count` of the bands, spread evenly from the first to the last,
    /// instead of every `tick_margin`-th.
    ///
    /// With [`Self::band_count`] set, the labels spread over all the bands, so
    /// they keep their places as the data grows; one that falls on an empty band
    /// is not drawn yet.
    pub fn band_tick_count(mut self, count: usize) -> Self {
        self.band_tick_count = Some(count);
        self
    }

    pub fn grid(mut self, grid: bool) -> Self {
        self.grid = grid;
        self
    }

    /// Draw the grid dashed or solid.
    ///
    /// Default is true.
    pub fn grid_dashed(mut self, dashed: bool) -> Self {
        self.grid_dashed = dashed;
        self
    }

    /// Set the bar alignment.
    ///
    /// Default is [`BarAlignment::Bottom`].
    pub fn alignment(mut self, alignment: BarAlignment) -> Self {
        self.alignment = alignment;
        self
    }

    /// Set the corner radii applied to every bar rectangle.
    ///
    /// Use [`Corners::all`] for uniform rounding, or construct [`Corners`] manually
    /// to round only specific corners (e.g. just the tip end of each bar).
    pub fn corner_radii(mut self, corner_radii: impl Into<Corners<Pixels>>) -> Self {
        self.corner_radii = corner_radii.into();
        self
    }

    /// Set the gap between neighbouring bars, as a share of each band.
    ///
    /// Default is 0.4.
    pub fn padding_inner(mut self, padding: f32) -> Self {
        self.padding_inner = padding;
        self
    }

    /// Set the gap before the first bar and after the last, as a share of a band.
    ///
    /// Default is 0.2.
    pub fn padding_outer(mut self, padding: f32) -> Self {
        self.padding_outer = padding;
        self
    }

    /// Keep every bar at most `width` wide, so a few bars across a wide chart
    /// stay narrow instead of filling their bands.
    ///
    /// Default is 30px.
    pub fn max_band_width(mut self, width: impl Into<Pixels>) -> Self {
        self.max_band_width = width.into();
        self
    }

    /// Draw every bar at least `length` pixels long, so a zero or tiny value
    /// still shows a stub instead of disappearing into the baseline.
    ///
    /// The stub grows the way the bar's value would: away from the zero line,
    /// to the negative side for a negative value and to the positive side for
    /// zero. A bar already that long is left alone.
    ///
    /// Default is 0.
    pub fn min_length(mut self, length: f32) -> Self {
        self.min_length = length;
        self
    }

    /// The band scale (matching `paint`): spans the height for horizontal bars, the width
    /// otherwise. Shared by `tooltip_state` and `tooltip`.
    fn band_scale(&self, bounds: Bounds<Pixels>) -> Option<ScaleBand<B>> {
        let band_fn = self.band.as_ref()?;
        let band_extent = if self.alignment.is_horizontal() {
            bounds.size.height.as_f32()
        } else {
            bounds.size.width.as_f32()
        };
        // Value-axis labels eat into the band extent at one end; `band_offset`
        // shifts the bands away from that end when it is the leading one.
        let extent = (band_extent - self.value_axis_gap()).max(0.);
        let max_band_width = self.max_band_width.as_f32() * self.bars_per_band();
        Some(
            ScaleBand::new(self.data.iter().map(|v| band_fn(v)), [0., extent])
                .band_count(self.band_count.unwrap_or(0))
                .max_band_width(max_band_width)
                .padding_inner(self.padding_inner)
                .padding_outer(self.padding_outer),
        )
    }

    /// How many bar widths a band is wide, with the gaps between its bars.
    fn bars_per_band(&self) -> f32 {
        if self.stacked {
            return 1.;
        }
        let gaps = self.series.len() - 1;
        self.series.len() as f32 + gaps as f32 * GROUP_GAP
    }

    /// Offset added to every band-scale tick.
    ///
    /// [`ScaleBand`] ignores the start of its range, so vertical bars are shifted
    /// by hand to clear the value-axis labels on their left. Horizontal bars put
    /// those labels below the plot, past the end of the band axis, so they need no
    /// shift.
    fn band_offset(&self) -> f32 {
        if self.alignment.is_horizontal() {
            0.
        } else {
            self.value_axis_gap()
        }
    }

    /// The value axis for `bounds`: the scale the bars grow along, and the
    /// pixel positions of its baseline and far edge. `paint` lays the bars out
    /// on it and the tooltip reads the hovered bar's frame from it.
    fn value_scale(&self, bounds: Bounds<Pixels>) -> Option<(ScaleLinear<V>, f32, f32)> {
        self.has_values().then_some(())?;
        let value_dim = if self.alignment.is_horizontal() {
            bounds.size.width.as_f32()
        } else {
            bounds.size.height.as_f32()
        };
        let axis_gap = self.label_axis_gap();
        // For horizontal charts the band labels (category names) are rendered
        // along the value axis and can be arbitrarily wide, so we measure the
        // actual maximum label width instead of using a fixed constant.
        // Similarly, value labels (numbers) at the bar ends are measured so the
        // scale range is always shrunk by exactly the right amount.
        // Vertical bars keep a line of text clear past the tallest bar when they
        // carry value labels, so the label above it stays inside the chart.
        let far_gap = if self.has_outer_labels() {
            TEXT_HEIGHT
        } else {
            10.
        };
        let (band_gap, value_end_gap) = if self.alignment.is_horizontal() {
            self.horizontal_gaps
        } else {
            (axis_gap, far_gap)
        };
        // The baseline, and the far edge opposite it.
        let (baseline, far) = match self.alignment {
            BarAlignment::Bottom => (value_dim - axis_gap, far_gap),
            BarAlignment::Top => (axis_gap, value_dim - far_gap),
            BarAlignment::Left => (band_gap, value_dim - value_end_gap),
            BarAlignment::Right => (value_dim - band_gap, value_end_gap),
        };
        let (lo, hi) = self.nice_value_extent();
        let scale = ScaleLinear::new(
            [
                V::from_str_radix(&lo.to_string(), 10).ok()?,
                V::from_str_radix(&hi.to_string(), 10).ok()?,
            ],
            [baseline, far],
        );
        Some((scale, baseline, far))
    }

    /// Whether there is a series to draw.
    fn has_values(&self) -> bool {
        self.series[0].value.is_some()
    }

    /// The values of datum `d` that have a bar, each with the index of its series.
    ///
    /// A lone series has one for every datum: the label and the tooltip of a
    /// value that is not finite show at zero.
    fn bar_values<'a>(&'a self, d: &'a T) -> impl Iterator<Item = (usize, V)> + 'a {
        let is_lone = self.series.len() == 1;
        self.all_values(d)
            .filter_map(move |(series, value)| match is_finite(value) {
                true => Some((series, value)),
                false => is_lone.then(|| (series, V::zero())),
            })
    }

    /// The finite values of datum `d`, each with the index of its series.
    fn values<'a>(&'a self, d: &'a T) -> impl Iterator<Item = (usize, V)> + 'a {
        self.all_values(d).filter(|(_, value)| is_finite(*value))
    }

    fn all_values<'a>(&'a self, d: &'a T) -> impl Iterator<Item = (usize, V)> + 'a {
        self.series
            .iter()
            .enumerate()
            .filter_map(move |(ix, series)| Some((ix, series.value.as_ref()?(d))))
    }

    /// Lay out the bars of datum `d`, in the order of their series.
    fn layout_bars<'a>(
        &self,
        d: &'a T,
        band_scale: &ScaleBand<B>,
        value_scale: &ScaleLinear<V>,
        zero: f32,
    ) -> Vec<BarRect<'a, T>> {
        let Some(band) = self
            .band
            .as_ref()
            .and_then(|band_fn| band_scale.tick(&band_fn(d)))
        else {
            return vec![];
        };
        let band = band + self.band_offset();
        let width = band_scale.band_width() / self.bars_per_band();
        // Where the next bar of a stack starts, above and below zero.
        let (mut above, mut below) = (V::zero(), V::zero());

        let mut bars: Vec<_> = self
            .bar_values(d)
            .filter_map(|(series, value)| {
                let (from, to) = if self.stacked {
                    let total = if value < V::zero() {
                        &mut below
                    } else {
                        &mut above
                    };
                    let from = *total;
                    *total = from + value;
                    (from, *total)
                } else {
                    (V::zero(), value)
                };
                let (base, end) = if self.stacked {
                    (value_scale.tick(&from)?, value_scale.tick(&to)?)
                } else {
                    let end = bar_end(value_scale, value, zero, self.alignment, self.min_length)?;
                    (zero, end)
                };
                let cross = if self.stacked {
                    band
                } else {
                    band + series as f32 * width * (1. + GROUP_GAP)
                };
                Some(BarRect {
                    datum: d,
                    series,
                    values: (from.to_f32()?, to.to_f32()?),
                    cross,
                    width,
                    base,
                    end,
                    corner_radii: self.corner_radii,
                })
            })
            .collect();

        if self.stacked {
            self.round_stack(&mut bars);
        }
        bars
    }

    /// Keep the corners at the two ends of the stack `bars` make, and square
    /// the ones where they meet.
    fn round_stack(&self, bars: &mut [BarRect<T>]) {
        let ends = bars.iter().flat_map(|bar| [bar.base, bar.end]);
        let (lo, hi) = ends.fold((f32::MAX, f32::MIN), |(lo, hi), end| {
            (lo.min(end), hi.max(end))
        });
        for bar in bars {
            let radii = &mut bar.corner_radii;
            let (start, end) = if self.alignment.is_horizontal() {
                (
                    [&mut radii.top_left, &mut radii.bottom_left],
                    [&mut radii.top_right, &mut radii.bottom_right],
                )
            } else {
                (
                    [&mut radii.top_left, &mut radii.top_right],
                    [&mut radii.bottom_left, &mut radii.bottom_right],
                )
            };
            if bar.base.min(bar.end) > lo {
                start.into_iter().for_each(|radius| *radius = px(0.));
            }
            if bar.base.max(bar.end) < hi {
                end.into_iter().for_each(|radius| *radius = px(0.));
            }
        }
    }

    /// Whether bands have bars on both sides of zero, which leave no side free
    /// for a band label. All of them then line up at the low end of the axis.
    ///
    /// A single series flips each label to the side its bar leaves empty.
    fn has_bars_on_both_sides(&self) -> bool {
        if self.series.len() == 1 {
            return false;
        }
        let (lo, hi) = self.data_extent();
        lo < 0. && hi > 0.
    }

    /// Whether value labels stand past the ends of the bars. In a stack they
    /// are inside them.
    fn has_outer_labels(&self) -> bool {
        !self.stacked && self.series.iter().any(|series| series.label.is_some())
    }

    /// The room for the band labels of vertical bars, and for the value labels
    /// of the bars that hang down to them.
    fn label_axis_gap(&self) -> f32 {
        match (
            self.label_axis,
            self.has_bars_on_both_sides() && self.has_outer_labels(),
        ) {
            (false, _) => 0.,
            (true, false) => AXIS_GAP,
            (true, true) => AXIS_GAP + TEXT_HEIGHT,
        }
    }

    /// The lowest and the highest value a bar reaches, or zero.
    fn data_extent(&self) -> (f32, f32) {
        *self.extent.get_or_init(|| {
            self.data.iter().fold((0.0_f32, 0.0_f32), |(lo, hi), d| {
                let (mut below, mut above) = (0.0_f32, 0.0_f32);
                for (_, value) in self.values(d) {
                    let value = value.to_f32().unwrap_or(0.);
                    let (value_below, value_above) = (value.min(0.), value.max(0.));
                    if self.stacked {
                        below += value_below;
                        above += value_above;
                    } else {
                        below = below.min(value_below);
                        above = above.max(value_above);
                    }
                }
                (lo.min(below), hi.max(above))
            })
        })
    }

    /// The color a tooltip row shows for `bar`: the bar's, the first stop of a
    /// gradient, or the default fill when `fill` returns a gradient, whose
    /// stops can't be read back.
    fn bar_color(&self, bar: &BarRect<T>, bounds: Bounds<Pixels>, cx: &App) -> Hsla {
        let default = series_color(bar.series, cx);
        let series = &self.series[bar.series];
        if let Some(fill) = series.fill_gradient.as_ref() {
            let (lo, hi) = self.data_extent();
            let [first, _] = bar_gradient(fill.as_ref(), bar.datum, bar.values, lo..=hi);
            return first.color;
        }
        let Some(fill) = series.fill.as_ref() else {
            return default;
        };
        let chart_bounds = Bounds {
            origin: Point::new(0., 0.),
            size: Size::new(bounds.size.width.as_f32(), bounds.size.height.as_f32()),
        };
        fill(
            bar.datum,
            bar.frame(self.alignment),
            chart_bounds,
            self.alignment,
        )
        .as_solid()
        .unwrap_or(default)
    }

    /// The default color of a label inside `bar`, readable on what its fill,
    /// which may be translucent, looks like over the background.
    fn inner_label_color(&self, bar: &BarRect<T>, bounds: Bounds<Pixels>, cx: &App) -> Hsla {
        let fill = self.bar_color(bar, bounds, cx);
        readable_color_on(cx.theme().background.blend(fill))
    }

    /// The gutter the value-axis labels take along the band axis: none unless
    /// they are shown outside the plot.
    fn value_axis_gap(&self) -> f32 {
        if !self.value_axis || self.value_axis_label_placement != AxisLabelPlacement::Outside {
            0.
        } else if self.alignment.is_horizontal() {
            // Below the plot, where the gap is a line of text tall.
            VALUE_AXIS_GAP
        } else {
            self.value_label_gap
        }
    }

    /// The bands the band axis is laid out for: the data's, or the
    /// [`Self::band_count`] when larger.
    fn band_slots(&self) -> usize {
        self.band_count.unwrap_or(0).max(self.data.len())
    }

    /// The values the bars reach plus zero, widened outward to round tick steps
    /// (d3 `nice`).
    fn nice_value_extent(&self) -> (f32, f32) {
        let (lo, hi) = self.data_extent();
        nice_extent(lo, hi, self.value_tick_count)
    }

    /// The value-axis tick label text, from the domain maximum at the far end
    /// down to the minimum at the baseline, matching the value scale.
    fn value_tick_labels(&self) -> Vec<SharedString> {
        if !self.has_values() {
            return vec![];
        }
        let (lo, hi) = self.nice_value_extent();
        let steps = (self.value_tick_count - 1) as f32;
        (0..self.value_tick_count)
            .map(|i| {
                let value = (hi - (hi - lo) * i as f32 / steps) as f64;
                match self.value_tick_format.as_ref() {
                    Some(format) => format(value),
                    None => format_tick(value),
                }
            })
            .collect()
    }

    /// The room the band labels of horizontal bars take, with the gaps around them.
    fn band_labels_width(&self, window: &mut Window) -> f32 {
        let Some(band_fn) = self.band.as_ref().filter(|_| self.label_axis) else {
            return 0.;
        };
        self.data
            .iter()
            .map(|v| measure_text_width(&band_fn(v).into(), px(TEXT_SIZE), window))
            .fold(0f32, f32::max)
            + TEXT_GAP * 2.
    }

    /// Label gaps `(band_side, value_end_side)` reserved along the value axis for
    /// horizontal bars, measured from the actual label text. Measured once per frame
    /// in `prepaint` and kept in `horizontal_gaps`, so `paint` and the tooltip share
    /// one measurement and the crosshair lines up with the bar region.
    fn measure_horizontal_gaps(&self, window: &mut Window) -> (f32, f32) {
        let font_size = px(TEXT_SIZE);
        let band_gap = self.band_labels_width(window);
        let label_width = self
            .series
            .iter()
            .filter_map(|series| series.label.as_ref())
            .flat_map(|label_fn| self.data.iter().map(|v| label_fn(v)))
            .map(|label| measure_text_width(&label, font_size, window))
            .reduce(f32::max);
        let value_end_gap = match label_width {
            Some(width) if !self.stacked => width + TEXT_GAP * 2.,
            _ => TEXT_GAP * 4.,
        };
        let band_gap = if self.has_outer_labels() && self.data_extent().0 < 0. {
            band_gap + label_width.unwrap_or(0.) + TEXT_GAP
        } else {
            band_gap
        };
        // The value-axis tick labels are centred on their ticks, so the ones at
        // either end of the axis hang half a label past it: keep that half clear
        // on both sides, as the vertical value axis keeps its labels clear.
        let value_label_half = if self.value_axis {
            self.value_tick_labels()
                .iter()
                .map(|label| measure_text_width(label, font_size, window))
                .fold(0f32, f32::max)
                / 2.
        } else {
            0.
        };
        (
            band_gap.max(value_label_half),
            value_end_gap.max(value_label_half),
        )
    }

    /// The extent `(start, length)` of the bars along the value axis, which the
    /// hover is confined to so the axis labels never show a tooltip.
    fn value_extent(&self, bounds: Bounds<Pixels>) -> (f32, f32) {
        if self.alignment.is_horizontal() {
            let (band_gap, value_end_gap) = self.horizontal_gaps;
            let length = (bounds.size.width.as_f32() - band_gap - value_end_gap).max(0.);
            let start = if matches!(self.alignment, BarAlignment::Left) {
                band_gap
            } else {
                value_end_gap
            };
            (start, length)
        } else {
            let axis_gap = self.label_axis_gap();
            let length = bounds.size.height.as_f32() - axis_gap;
            let start = if matches!(self.alignment, BarAlignment::Top) {
                axis_gap
            } else {
                0.
            };
            (start, length)
        }
    }

    /// Whether the cursor is over a bar's row or column rather than the axis labels.
    fn is_over_bars(&self, position: Point<Pixels>, bounds: Bounds<Pixels>) -> bool {
        let (start, length) = self.value_extent(bounds);
        if self.alignment.is_horizontal() {
            let value_labels_top = bounds.size.height.as_f32() - VALUE_AXIS_GAP;
            (start..=start + length).contains(&position.x.as_f32())
                && !(self.value_axis_gap() > 0. && position.y.as_f32() > value_labels_top)
        } else {
            (start..=start + length).contains(&position.y.as_f32())
                && position.x.as_f32() >= self.band_offset()
        }
    }
}

impl<T, B, V> Plot for BarChart<T, B, V>
where
    B: Eq + Hash + Into<SharedString> + 'static,
    V: PlotValue,
{
    fn prepaint(
        &mut self,
        _bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        self.horizontal_gaps = if self.alignment.is_horizontal() {
            self.measure_horizontal_gaps(window)
        } else {
            (0., 0.)
        };
        if self.value_axis && !self.alignment.is_horizontal() {
            self.value_label_gap = value_axis_gap(self.value_tick_labels(), window);
        }
        vec![]
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(band_fn) = self.band.as_ref() else {
            return;
        };

        let total_width = bounds.size.width.as_f32();
        let total_height = bounds.size.height.as_f32();
        let alignment = self.alignment;
        let is_horizontal = alignment.is_horizontal();

        // Band scale spans the full extent perpendicular to the value axis. Shared with the
        // tooltip via `band_scale()` so the bars and the hover crosshair stay aligned.
        let Some(band_scale) = self.band_scale(bounds) else {
            return;
        };
        let band_width = band_scale.band_width();

        let Some((value_scale, baseline, far)) = self.value_scale(bounds) else {
            return;
        };

        // Where zero sits along the value axis. Bars grow from here rather than from
        // the geometric baseline, so negative values extend to the opposite side. With
        // no negative data zero is the domain minimum and this is the baseline.
        let zero_pixel = value_scale.tick(&V::zero()).unwrap_or(baseline);
        let band_offset = self.band_offset();
        let bars: Vec<_> = self
            .data
            .iter()
            .map(|d| self.layout_bars(d, &band_scale, &value_scale, zero_pixel))
            .collect();

        // Grid lines and the zero line span their bounds edge to edge, so they are
        // painted into bounds inset by the value-axis gap. Without this they run
        // straight through the value-axis labels.
        let value_axis_gap = self.value_axis_gap();
        let plot_bounds = if is_horizontal {
            Bounds {
                origin: bounds.origin,
                size: Size::new(bounds.size.width, bounds.size.height - px(value_axis_gap)),
            }
        } else {
            Bounds {
                origin: bounds.origin + point(px(value_axis_gap), px(0.)),
                size: Size::new(bounds.size.width - px(value_axis_gap), bounds.size.height),
            }
        };

        // Draw band axis (with categorical labels).
        let mut axis = PlotAxis::new().stroke(cx.theme().border);
        // The line the band labels stand at when they don't stand at zero.
        let low_end = self.has_bars_on_both_sides().then(|| match alignment {
            BarAlignment::Bottom => total_height - AXIS_GAP,
            BarAlignment::Top => AXIS_GAP,
            BarAlignment::Left => self.band_labels_width(window),
            BarAlignment::Right => total_width - self.band_labels_width(window),
        });
        if self.label_axis {
            match alignment {
                BarAlignment::Bottom | BarAlignment::Top => {
                    axis = axis.x(zero_pixel);

                    // Labels are placed one at a time rather than through
                    // `x_label`, because a chart with negative values needs them
                    // on either side of the zero line: each label goes on the side
                    // its own bar leaves empty.
                    let labeled =
                        labeled_items(self.band_slots(), self.band_tick_count, self.tick_margin);
                    let labels = self
                        .data
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| labeled[*i])
                        .filter_map(|(_, d)| {
                            let band_x = band_scale.tick(&band_fn(d))?;
                            let value = self
                                .values(d)
                                .map(|(_, value)| value.to_f32().unwrap_or(0.))
                                .max_by(|a, b| a.abs().total_cmp(&b.abs()))
                                .unwrap_or(0.);
                            let (axis_y, below) = match low_end {
                                Some(low_end) => (low_end, alignment == BarAlignment::Bottom),
                                None => (zero_pixel, label_below_zero_line(value, alignment)),
                            };
                            let label_y = if below {
                                axis_y + TEXT_GAP
                            } else {
                                axis_y - TEXT_GAP - TEXT_SIZE
                            };

                            Some(
                                Text::new(
                                    band_fn(d).into(),
                                    point(px(band_x + band_offset + band_width / 2.), px(label_y)),
                                    cx.theme().muted_foreground,
                                )
                                .align(TextAlign::Center),
                            )
                        })
                        .collect();
                    PlotLabel::new(labels).paint(&bounds, window, cx);
                }
                BarAlignment::Left | BarAlignment::Right => {
                    let labels = build_band_labels(
                        &self.data,
                        band_fn.as_ref(),
                        &band_scale,
                        band_width,
                        &labeled_items(self.band_slots(), self.band_tick_count, self.tick_margin),
                        cx.theme().muted_foreground,
                    );
                    let (side, align) = if matches!(alignment, BarAlignment::Left) {
                        (AxisLabelSide::Start, TextAlign::Right)
                    } else {
                        (AxisLabelSide::End, TextAlign::Left)
                    };
                    axis = axis
                        .y(low_end.unwrap_or(zero_pixel))
                        .y_label_side(side)
                        .y_label(labels.into_iter().map(|t| t.align(align)));
                }
            }
        }
        axis.paint(&plot_bounds, window, cx);

        let value_ticks = value_tick_positions(far, baseline, self.value_tick_count);
        let steps = value_ticks.len() - 1;

        // Draw grid, excluding the line at the baseline.
        if self.grid {
            let grid = Grid::new().stroke(cx.theme().chart_grid);
            let grid = if self.grid_dashed {
                grid.dash_array(&[px(4.), px(2.)])
            } else {
                grid
            };
            let lines = value_ticks[..steps].to_vec();
            let grid = if is_horizontal {
                grid.x(lines)
            } else {
                grid.y(lines)
            };
            grid.paint(&plot_bounds, window);
        }

        // Labels inside the plot are painted after the bars, so no bar covers them.
        let mut inside_labels = None;
        if self.value_axis {
            // Ticks run from `far` (the domain maximum) to `baseline` (the minimum),
            // so the labels walk the domain in the same direction.
            let color = cx.theme().muted_foreground;
            let texts = self
                .value_tick_labels()
                .into_iter()
                .zip(value_ticks.iter().copied());

            match self.value_axis_label_placement {
                // The labels go in the gap `band_scale` kept clear for them,
                // right-aligned against the plot area for vertical bars and centred
                // under it otherwise.
                AxisLabelPlacement::Outside => {
                    let labels = texts.map(|(text, tick)| AxisText::new(text, px(tick), color));
                    let value_axis = if is_horizontal {
                        PlotAxis::new()
                            .x_axis(false)
                            .x(px(total_height - VALUE_AXIS_GAP))
                            .x_label(labels.map(|t| t.align(TextAlign::Center)))
                    } else {
                        PlotAxis::new()
                            .y_axis(false)
                            .y(px(value_axis_gap - TEXT_GAP * 2.))
                            .y_label(labels.map(|t| t.align(TextAlign::Right)))
                    };
                    value_axis.paint(&bounds, window, cx);
                }
                // Over the plot beside each grid line: above it for vertical bars
                // but for the topmost, which would leave the plot, and along the
                // bottom edge for horizontal ones.
                AxisLabelPlacement::Inside => {
                    let labels = texts
                        .map(|(text, tick)| {
                            if is_horizontal {
                                Text::new(text, point(tick, total_height - TEXT_HEIGHT), color)
                                    .align(TextAlign::Center)
                            } else {
                                let top = if tick < TEXT_HEIGHT {
                                    tick + TEXT_GAP
                                } else {
                                    tick - TEXT_HEIGHT
                                };
                                Text::new(text, point(TEXT_GAP, top), color)
                            }
                        })
                        .collect();
                    inside_labels = Some(PlotLabel::new(labels));
                }
            }
        }

        // Draw bars.
        let fills: Vec<_> = self
            .series
            .iter()
            .enumerate()
            .map(|(ix, series)| {
                let default: Background = series_color(ix, cx).into();
                (series.fill.clone(), series.fill_gradient.clone(), default)
            })
            .collect();

        // Chart bounds in pixel space, with origin (0, 0) and size equal to
        // the full chart extent. Passed to user `fill` closures so they can
        // position chart-wide backgrounds (gradients, patterns, etc.).
        let chart_bounds: Bounds<f32> = Bounds {
            origin: Point::new(0., 0.),
            size: Size::new(total_width, total_height),
        };

        // Chart data range in f32 — passed to `fill_gradient` callers and used
        // by the `chart_to_bar` remap helper.
        let (lo, hi) = self.data_extent();
        let chart_range = lo..=hi;

        // The bars of the hovered band keep their color while the others fade
        // behind them. The highlight springs between bands, so each band's emphasis
        // follows its distance from it and the focus hands over as it slides.
        let hover = self.hover;
        let step = band_scale.step().max(f32::EPSILON);
        let bars_per_band = self.bars_per_band();
        let stacked = self.stacked;
        let emphasis = move |bar: &BarRect<T>| -> f32 {
            let Some(hover) = hover else {
                return 1.;
            };
            let offset = if stacked { 0. } else { bar.series as f32 };
            let band = bar.cross - offset * bar.width * (1. + GROUP_GAP);
            let center = band + bar.width * bars_per_band / 2.;
            let distance = ((center - hover.center).abs() / step).min(1.);
            1. - HOVER_DIM * hover.focus * distance
        };

        // Every bar grows out of the zero line together as the chart appears,
        // the way Chart.js draws bars in.
        let appear = self.appear.get().progress();
        let grow = move |tick: f32| zero_pixel + (tick - zero_pixel) * appear;

        // `Bar` rounds all of its bars alike, so the ends of a stack and the bars
        // between them are painted apart.
        let mut groups: Vec<(Corners<Pixels>, Vec<BarRect<T>>)> = vec![];
        for bar in bars.into_iter().flatten() {
            match groups
                .iter_mut()
                .find(|(radii, _)| *radii == bar.corner_radii)
            {
                Some((_, group)) => group.push(bar),
                None => groups.push((bar.corner_radii, vec![bar])),
            }
        }
        let bar_width = band_scale.band_width() / bars_per_band;
        let fills = Rc::new(fills);
        let bar = |bars: Vec<_>| {
            Bar::new()
                .data(bars)
                .alignment(alignment)
                .band_width(bar_width)
                .cross(|bar: &&BarRect<T>| Some(bar.cross))
                .base(move |bar| grow(bar.base))
                .value(move |bar| Some(grow(bar.end)))
        };
        for (corner_radii, group) in &groups {
            let (fills, chart_range) = (fills.clone(), chart_range.clone());
            bar(group.iter().collect())
                .corner_radii(*corner_radii)
                .fill(move |bar, frame, alignment| {
                    let bg = match &fills[bar.series] {
                        (_, Some(gradient), _) => {
                            let [s0, s1] = bar_gradient(
                                gradient.as_ref(),
                                bar.datum,
                                bar.values,
                                chart_range.clone(),
                            );
                            linear_gradient(alignment.gradient_angle(), s0, s1)
                        }
                        (Some(fill), _, _) => fill(bar.datum, frame, chart_bounds, alignment),
                        (_, _, default) => *default,
                    };
                    bg.opacity(emphasis(bar))
                })
                .paint(&bounds, window, cx);
        }
        // Value labels go over every bar and fade in with them.
        let labels: Vec<_> = self
            .series
            .iter()
            .map(|series| (series.label.clone(), series.label_color.clone()))
            .collect();
        let label = move |bar: &BarRect<T>, p: Point<Pixels>, default: Hsla| {
            let (Some(label), color) = &labels[bar.series] else {
                return None;
            };
            let color = color.as_ref().map_or(default, |color| color(bar.datum));
            Some(Text::new(label(bar.datum), p, color.opacity(appear)))
        };
        let labeled = groups
            .iter()
            .flat_map(|(_, group)| group)
            .filter(|bar| self.series[bar.series].label.is_some());
        if self.stacked {
            // In the middle of its part of the stack, where that has room for it.
            let texts = labeled
                .filter_map(|bar| {
                    let along = (grow(bar.base) + grow(bar.end)) / 2.;
                    let cross = bar.cross + bar.width / 2.;
                    let (center, middle) = if is_horizontal {
                        (along, cross)
                    } else {
                        (cross, along)
                    };
                    let color = self.inner_label_color(bar, bounds, cx);
                    let text = label(bar, point(px(center), px(middle - TEXT_SIZE / 2.)), color)?;
                    let length = (grow(bar.end) - grow(bar.base)).abs();
                    let width = measure_text_width(&text.text, px(TEXT_SIZE), window);
                    stack_label_fits(is_horizontal, length, bar.width, width)
                        .then(|| text.align(TextAlign::Center))
                })
                .collect();
            PlotLabel::new(texts).paint(&bounds, window, cx);
        } else if self.has_outer_labels() {
            // Past the end of its bar, which a negative one has on the other side.
            let label_color = cx.theme().foreground;
            bar(labeled.collect())
                .fill(|_, _, _| gpui::transparent_black())
                .label(move |bar, p| {
                    let align = match alignment {
                        BarAlignment::Bottom | BarAlignment::Top => TextAlign::Center,
                        _ if bar.end < bar.base => TextAlign::Right,
                        _ if bar.end > bar.base => TextAlign::Left,
                        BarAlignment::Left => TextAlign::Left,
                        BarAlignment::Right => TextAlign::Right,
                    };
                    let text = label(bar, p, label_color);
                    text.into_iter().map(|text| text.align(align)).collect()
                })
                .paint(&bounds, window, cx);
        }

        if let Some(labels) = inside_labels {
            labels.paint(&bounds, window, cx);
        }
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
        let band_fn = self.band.as_ref()?;
        self.has_values().then_some(())?;

        // Skip the tooltip when the cursor is over the axis labels, not a bar.
        if !self.is_over_bars(position, bounds) {
            return None;
        }

        // Only the band scale is needed to hit-test which bar is hovered; the label
        // gaps were measured in `prepaint`, so no `window` is required here.
        let is_horizontal = self.alignment.is_horizontal();
        let band_scale = self.band_scale(bounds)?;
        let band_offset = self.band_offset();
        let cursor_band = if is_horizontal {
            position.y
        } else {
            position.x
        };
        let (index, center) = hovered_band(
            &self.data,
            band_fn.as_ref(),
            &band_scale,
            cursor_band.as_f32() - band_offset,
        )?;
        let center = center + band_offset;

        // Vertical bars: vertical crosshair at the bar's x. Horizontal bars: horizontal
        // crosshair at the bar's y. The box tracks the cursor either way.
        let cross_line = if is_horizontal {
            point(position.x, px(center))
        } else {
            point(px(center), position.y)
        };

        Some(TooltipState::new(index, cross_line, vec![]))
    }

    fn hover(&mut self, hover: Option<&PlotHover>, window: &mut Window, cx: &mut App) {
        self.hover = hover.map(|hover| {
            // The band slides to the hovered bar; on the first hovered frame it
            // adopts the bar instead of travelling from where the last hover ended.
            let target = if self.alignment.is_horizontal() {
                hover.state().cross_line.y
            } else {
                hover.state().cross_line.x
            };
            let center = hover.glide(("bar-chart", "band"), target, window, cx);
            BarHover {
                center: center.as_f32(),
                focus: hover.progress(),
            }
        });
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let band_fn = self.band.as_ref()?;
        let d = self.data.get(state.index)?;

        // Highlight the hovered bars with a translucent band their width, instead
        // of a hairline. Confined to the plot area so it doesn't cover the axis labels,
        // and centered where the band has glided to, which the other bars also fade by.
        let band_scale = self.band_scale(bounds)?;
        let band_width = band_scale.band_width();
        let center = self.hover.map_or(state.cross_line, |hover| {
            if self.alignment.is_horizontal() {
                point(state.cross_line.x, px(hover.center))
            } else {
                point(px(hover.center), state.cross_line.y)
            }
        });
        let (start, length) = self.value_extent(bounds);
        let cross_line = if self.alignment.is_horizontal() {
            CrossLine::new(center)
                .horizontal()
                .h_span(start, length)
                .band(px(band_width))
        } else {
            CrossLine::new(center)
                .span(start, length)
                .band(px(band_width))
        };

        // One row per series with a value: swatch + label + value.
        let (value_scale, baseline, _) = self.value_scale(bounds)?;
        let zero = value_scale.tick(&V::zero()).unwrap_or(baseline);
        let rows: Vec<_> = self
            .layout_bars(d, &band_scale, &value_scale, zero)
            .iter()
            .filter_map(|bar| {
                let series = &self.series[bar.series];
                let value = series.value.as_ref()?(d).to_f64()?;
                let name = series.name.clone().unwrap_or_default();
                Some((self.bar_color(bar, bounds, cx), name, value))
            })
            .collect();

        // Follow the cursor; `hover` already glides the band.
        let tooltip = Tooltip::new(cursor, bounds.size)
            .glide(false)
            .gap(px(8.))
            .cross_line(cross_line);

        let tooltip = self.tooltip_content.apply(
            tooltip,
            d,
            || Some(band_fn(d).into()),
            || (!rows.is_empty()).then_some(rows),
            window,
            cx,
        )?;

        Some(tooltip.into_any_element())
    }
}

// Leave a gap at both ends of the segment along the value axis.
fn stack_label_fits(horizontal: bool, length: f32, thickness: f32, text_width: f32) -> bool {
    let (along, across) = if horizontal {
        (text_width, TEXT_SIZE)
    } else {
        (TEXT_SIZE, text_width)
    };
    along + TEXT_GAP * 2. <= length && across <= thickness
}

fn is_finite<V: PlotValue>(value: V) -> bool {
    value.to_f64().is_some_and(f64::is_finite)
}

/// The end a bar showing `value` reaches along the value axis, at least
/// `min_length` pixels from `zero`.
fn bar_end<V>(
    scale: &ScaleLinear<V>,
    value: V,
    zero: f32,
    alignment: BarAlignment,
    min_length: f32,
) -> Option<f32>
where
    V: PlotValue,
{
    let tick = scale.tick(&value)?;
    Some(extend_to_min_length(
        tick,
        zero,
        value < V::zero(),
        alignment,
        min_length,
    ))
}

/// Push a bar's value end away from `zero` until the bar is `min` pixels long,
/// in the direction its value grows for `alignment`.
fn extend_to_min_length(
    tick: f32,
    zero: f32,
    negative: bool,
    alignment: BarAlignment,
    min: f32,
) -> f32 {
    if (tick - zero).abs() >= min {
        return tick;
    }
    let grows_toward_origin = matches!(alignment, BarAlignment::Bottom | BarAlignment::Right);
    if grows_toward_origin != negative {
        zero - min
    } else {
        zero + min
    }
}

/// The two stops `fill` gives datum `d` with a bar between the two `values`,
/// mapped from the chart's `range` onto the bar and clipped to it.
fn bar_gradient<T>(
    fill: &dyn Fn(&T, RangeInclusive<f32>, &dyn Fn(f32) -> f32) -> [LinearColorStop; 2],
    d: &T,
    (from, to): (f32, f32),
    range: RangeInclusive<f32>,
) -> [LinearColorStop; 2] {
    let bar_lo = from.min(to);
    let bar_span = (from.max(to) - bar_lo).max(f32::EPSILON);
    let chart_to_bar = |chart_value: f32| (chart_value - bar_lo) / bar_span;
    clip_stops_to_bar(fill(d, range, &chart_to_bar))
}

/// Clip a two-stop gradient to bar-local `[0, 1]`, interpolating colors at the
/// clip points so the on-bar gradient matches the (possibly broader) gradient
/// the caller defined.
///
/// When a stop position falls outside `[0, 1]` (e.g. because `chart_to_bar`
/// returned a value past the bar's edge for a chart-relative gradient),
/// gpui's renderer would clamp the position and lose the gradient effect.
/// This function instead replaces such a stop with the color sampled along
/// the line through both stops at position `0.0` or `1.0`, preserving the
/// visual slice.
fn clip_stops_to_bar(stops: [LinearColorStop; 2]) -> [LinearColorStop; 2] {
    let [a, b] = stops;
    let p0 = a.percentage;
    let p1 = b.percentage;
    let lerp = |t: f32| -> Hsla {
        Hsla {
            h: a.color.h + (b.color.h - a.color.h) * t,
            s: a.color.s + (b.color.s - a.color.s) * t,
            l: a.color.l + (b.color.l - a.color.l) * t,
            a: a.color.a + (b.color.a - a.color.a) * t,
        }
    };
    let span = p1 - p0;
    let sample = |target: f32| -> Hsla {
        if span.abs() < f32::EPSILON {
            a.color
        } else {
            lerp((target - p0) / span)
        }
    };
    let new_a = if (0. ..=1.).contains(&p0) {
        a
    } else {
        LinearColorStop {
            color: sample(p0.clamp(0., 1.)),
            percentage: p0.clamp(0., 1.),
        }
    };
    let new_b = if (0. ..=1.).contains(&p1) {
        b
    } else {
        LinearColorStop {
            color: sample(p1.clamp(0., 1.)),
            percentage: p1.clamp(0., 1.),
        }
    };
    [new_a, new_b]
}

/// Whether a vertical bar's category label belongs below the zero line.
///
/// A bar grows away from the zero line, so its label goes on the side the bar
/// leaves empty. Which side that is flips with both the sign of the value and the
/// alignment. A zero-length bar counts as positive, which puts its label in the
/// axis gap rather than inside the plot.
fn label_below_zero_line(value: f32, alignment: BarAlignment) -> bool {
    (value < 0.) == (alignment == BarAlignment::Top)
}

/// `count` evenly spaced tick positions along the value axis.
///
/// Runs from `far` (the value domain's maximum) through `baseline` (its minimum)
/// inclusive, so the last position is the baseline. `count` is at least 2.
fn value_tick_positions(far: f32, baseline: f32, count: usize) -> Vec<f32> {
    let steps = (count - 1) as f32;
    (0..count)
        .map(|i| far + (baseline - far) * i as f32 / steps)
        .collect()
}

/// Widen `lo..hi` outward so `count` evenly spaced ticks land on 1, 2, 2.5 or 5
/// times a power of ten.
pub(super) fn nice_extent(lo: f32, hi: f32, count: usize) -> (f32, f32) {
    let steps = count.saturating_sub(1).max(1) as f32;
    let span = hi - lo;
    // Every value is the same (zero, since the extent always holds zero), so
    // there is no span to scale: give each tick a step of one instead of an
    // empty domain that places no bar at all.
    if span == 0. && lo.is_finite() {
        return (lo, lo + steps);
    }
    // `is_finite` also rejects NaN, which `<=` lets through.
    if !span.is_finite() || span <= 0. {
        return (lo, hi);
    }
    let raw = span / steps;
    let pow = 10f32.powf(raw.log10().floor());
    for m in [1., 2., 2.5, 5., 10.] {
        let step = m * pow;
        let (nlo, nhi) = ((lo / step).floor() * step, (hi / step).ceil() * step);
        if (nhi - nlo) / step <= steps + 1e-3 {
            // Keep the tick count: grow the side away from zero if a step is spare.
            let spare = steps - ((nhi - nlo) / step).round();
            return if nlo < 0. && nhi <= 0. {
                (nlo - spare * step, nhi)
            } else {
                (nlo, nhi + spare * step)
            };
        }
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    #[test]
    fn nice_extent_rounds_the_axis() {
        use super::nice_extent;
        assert_eq!(nice_extent(0., 0., 5), (0., 4.));
        assert_eq!(nice_extent(0., 9834., 3), (0., 10000.));
        assert_eq!(nice_extent(0., 9834., 5), (0., 10000.));
        assert_eq!(nice_extent(0., 87., 5), (0., 100.));
        let (lo, hi) = nice_extent(-30., 87., 5);
        assert!(lo <= -30. && hi >= 87., "{lo} {hi}");
    }

    use super::*;
    use crate::{Theme, ThemeMode};
    use gpui::{ParentElement as _, Styled as _, div};
    use std::cell::Cell;

    fn bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), gpui::size(px(100.), px(100.)))
    }

    /// The bars of each datum, as `paint` lays them out.
    fn layout<T, B, V>(chart: &BarChart<T, B, V>) -> Vec<Vec<BarRect<'_, T>>>
    where
        B: Eq + Hash + Into<SharedString> + 'static,
        V: PlotValue,
    {
        let band_scale = chart.band_scale(bounds()).expect("a band scale");
        let (value_scale, baseline, _) = chart.value_scale(bounds()).expect("a value scale");
        let zero = value_scale.tick(&V::zero()).unwrap_or(baseline);
        chart
            .data
            .iter()
            .map(|d| chart.layout_bars(d, &band_scale, &value_scale, zero))
            .collect()
    }

    fn frames<T, B, V>(chart: &BarChart<T, B, V>) -> Vec<Vec<Bounds<f32>>>
    where
        B: Eq + Hash + Into<SharedString> + 'static,
        V: PlotValue,
    {
        layout(chart)
            .iter()
            .map(|bars| bars.iter().map(|bar| bar.frame(chart.alignment)).collect())
            .collect()
    }

    fn bottom(frame: Bounds<f32>) -> f32 {
        frame.origin.y + frame.size.height
    }

    #[test]
    fn test_label_below_zero_line() {
        // Bottom-aligned: positive bars grow up, leaving the space below free.
        assert!(label_below_zero_line(5., BarAlignment::Bottom));
        assert!(label_below_zero_line(0., BarAlignment::Bottom));
        assert!(!label_below_zero_line(-5., BarAlignment::Bottom));

        // Top-aligned bars grow the other way, so the sides swap.
        assert!(!label_below_zero_line(5., BarAlignment::Top));
        assert!(!label_below_zero_line(0., BarAlignment::Top));
        assert!(label_below_zero_line(-5., BarAlignment::Top));
    }

    #[test]
    fn test_value_tick_positions() {
        // Both ends are included, so 5 ticks means 4 intervals.
        assert_eq!(
            value_tick_positions(10., 110., 5),
            vec![10., 35., 60., 85., 110.]
        );

        // Top-aligned charts have the baseline before the far edge.
        assert_eq!(value_tick_positions(110., 10., 3), vec![110., 60., 10.]);

        assert_eq!(value_tick_positions(0., 50., 2), vec![0., 50.]);
    }

    #[test]
    fn test_min_length_extends_away_from_zero() {
        // A zero or tiny bar grows the way a positive one would.
        assert_eq!(
            extend_to_min_length(100., 100., false, BarAlignment::Bottom, 2.),
            98.
        );
        assert_eq!(
            extend_to_min_length(10., 10., false, BarAlignment::Top, 2.),
            12.
        );
        assert_eq!(
            extend_to_min_length(10., 10., false, BarAlignment::Left, 2.),
            12.
        );
        assert_eq!(
            extend_to_min_length(90., 90., false, BarAlignment::Right, 2.),
            88.
        );

        // A small negative bar grows to the other side of the zero line.
        assert_eq!(
            extend_to_min_length(50.5, 50., true, BarAlignment::Bottom, 2.),
            52.
        );

        // A bar already long enough is left alone.
        assert_eq!(
            extend_to_min_length(40., 100., false, BarAlignment::Bottom, 2.),
            40.
        );
    }

    #[test]
    fn value_tick_labels_walk_the_domain_from_the_far_end() {
        use super::BarChart;

        let chart = BarChart::new([10., 20.])
            .band(|v| format!("{v}"))
            .value(|v| *v)
            .value_tick_count(3);
        assert_eq!(chart.value_tick_labels(), vec!["20", "10", "0"]);

        let money = chart.value_tick_format(|v| format!("${v:.0}"));
        assert_eq!(money.value_tick_labels(), vec!["$20", "$10", "$0"]);

        // Labels spread over every band, so they stay put as the data grows.
        assert_eq!(money.band_count(12).band_slots(), 12);
    }

    #[gpui::test]
    fn a_repeated_band_keeps_later_bars_and_empty_slots_in_place(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            let data = [("A", 1.), ("A", 3.), ("B", 9.)];
            for alignment in [
                BarAlignment::Bottom,
                BarAlignment::Top,
                BarAlignment::Left,
                BarAlignment::Right,
            ] {
                for stacked in [false, true] {
                    let chart = BarChart::new(data)
                        .band(|d| d.0)
                        .value(|d| d.1)
                        .value(|d| d.1 / 2.)
                        .stacked(stacked)
                        .alignment(alignment)
                        .label_axis(false)
                        .value_axis(false)
                        .band_count(4);
                    let scale = chart.band_scale(bounds()).unwrap();
                    let at = |center: f32| {
                        let position = if alignment.is_horizontal() {
                            point(px(50.), px(center))
                        } else {
                            point(px(center), px(50.))
                        };
                        chart.tooltip_state(position, bounds(), cx)
                    };
                    for (category, row) in [("A", 0), ("B", 2)] {
                        let center = scale.tick(&category).unwrap() + scale.band_width() / 2.;
                        let hit = at(center).unwrap();
                        assert_eq!(hit.index, row);
                        let cross = if alignment.is_horizontal() {
                            hit.cross_line.y
                        } else {
                            hit.cross_line.x
                        };
                        assert_eq!(cross, px(center));
                    }
                    let b = scale.tick(&"B").unwrap() + scale.band_width() / 2.;
                    assert!(at(b + scale.step()).is_none());
                }
            }
        });
    }

    #[test]
    fn a_band_count_keeps_each_bar_in_its_band() {
        use gpui::{Bounds, point, px, size};

        use super::BarChart;
        use crate::plot::{AxisLabelPlacement, scale::Scale};

        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(40.), px(100.)));
        let chart = |data: &[f64], count| {
            BarChart::new(data.to_vec())
                .band(|v| format!("{v}"))
                .value(|v| *v)
                .band_count(count)
        };

        // Two bars laid out for four bands take the first half of the width.
        let wide = chart(&[1., 2.], 2).band_scale(bounds).unwrap();
        let narrow = chart(&[1., 2.], 4).band_scale(bounds).unwrap();
        assert_eq!(narrow.band_width() * 2., wide.band_width());
        assert!(narrow.tick(&"2".to_string()).unwrap() < 20.);

        // A bar keeps its place as the data grows into the empty bands.
        let grown = chart(&[1., 2., 3.], 4).band_scale(bounds).unwrap();
        assert_eq!(grown.tick(&"2".to_string()), narrow.tick(&"2".to_string()));
        assert_eq!(grown.band_width(), narrow.band_width());

        // Labels inside the plot leave the bars their full width.
        let outside = chart(&[1., 2.], 2).value_axis(true);
        let inside = chart(&[1., 2.], 2)
            .value_axis(true)
            .value_axis_label_placement(AxisLabelPlacement::Inside);
        assert_eq!(outside.value_axis_gap(), super::VALUE_AXIS_GAP);
        assert_eq!(inside.value_axis_gap(), 0.);
    }

    /// A tooltip row shows its bar's color: a solid fill as is, a
    /// `fill_gradient` by its first stop, and the default fill otherwise.
    #[gpui::test]
    fn the_tooltip_swatch_follows_the_bar_color(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let bars = || {
            BarChart::new([1., -2.])
                .band(|d: &f64| SharedString::from(format!("{d}")))
                .value(|d: &f64| *d)
        };
        let bounds = bounds();
        let color = |chart: BarChart<f64, SharedString, f64>, ix: usize, cx: &App| {
            chart.bar_color(&layout(&chart)[ix][0], bounds, cx)
        };
        let (default, solid, gradient, stops) = cx.update(|cx| {
            let gain = gpui::green();
            let loss = gpui::red();
            let default = color(bars(), 0, cx);
            let solid = bars().fill(move |d: &f64, _, _, _| if *d >= 0. { gain } else { loss });
            let solid = color(solid, 1, cx);
            let gradient = bars().fill(move |_: &f64, _, _, _| {
                linear_gradient(
                    0.,
                    gpui::linear_color_stop(gain, 0.),
                    gpui::linear_color_stop(loss, 1.),
                )
            });
            let gradient = color(gradient, 0, cx);
            let stops = bars().fill_gradient(move |_: &f64, _, _| {
                [
                    gpui::linear_color_stop(gain, 0.),
                    gpui::linear_color_stop(loss, 1.),
                ]
            });
            (default, solid, gradient, color(stops, 0, cx))
        });
        let chart_2 = cx.update(|cx| cx.theme().chart_2);

        assert_eq!(default, chart_2);
        assert_eq!(solid, gpui::red());
        assert_eq!(gradient, chart_2);
        assert_eq!(stops, gpui::green());
    }

    /// The tooltip reads each bar's frame as `paint` lays it out, so a `fill`
    /// that reads the frame colors the swatch as it colors the bar.
    #[test]
    fn the_tooltip_reads_the_painted_bar_frame() {
        let bars = BarChart::new([1., -2.])
            .band(|d: &f64| SharedString::from(format!("{d}")))
            .value(|d: &f64| *d);
        let band_scale = bars.band_scale(bounds()).expect("bars have a band scale");
        let [up, down] = [0, 1].map(|ix| frames(&bars)[ix][0]);

        // Both grow from zero: one up, one down twice as far.
        assert_eq!(up.origin.y + up.size.height, down.origin.y);
        assert!((down.size.height - 2. * up.size.height).abs() < 0.01);
        assert!(up.origin.x < down.origin.x);
        assert_eq!(up.size.width, band_scale.band_width());
    }

    #[test]
    fn all_zero_values_still_draw_their_min_length_stubs() {
        let bars = BarChart::new([0., 0.])
            .band(|d: &f64| SharedString::from(format!("{d}")))
            .value(|d: &f64| *d)
            .min_length(2.);

        assert_eq!(frames(&bars)[0][0].size.height, 2.);
    }

    /// Its label and its tooltip can say why there is no bar, such as "N/A".
    #[gpui::test]
    fn a_lone_series_keeps_a_datum_without_a_finite_value(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        for missing in [f64::NAN, f64::INFINITY] {
            let chart = BarChart::new([missing, 2.])
                .band(|d: &f64| SharedString::from(format!("{d}")))
                .value(|d: &f64| *d);
            assert_eq!(chart.data_extent(), (0., 2.));
            let frames = frames(&chart);
            assert_eq!(frames[0][0].size.height, 0.);
            assert_eq!(bottom(frames[0][0]), bottom(frames[1][0]));

            let state = TooltipState::new(0, point(px(10.), px(10.)), vec![]);
            let cx = cx.add_empty_window();
            let tooltip = cx.update(|window, cx| {
                chart.tooltip(&state, point(px(10.), px(10.)), bounds(), window, cx)
            });
            assert!(tooltip.is_some());
        }
    }

    /// A frame reads each value a few times, however many labels and gradients
    /// it paints.
    #[gpui::test]
    fn a_frame_reads_each_value_a_few_times(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let reads = Rc::new(Cell::new(0));
        let value = |scale: f64| {
            let reads = reads.clone();
            move |d: &usize| {
                reads.set(reads.get() + 1);
                *d as f64 * scale
            }
        };
        let stops = |_: &usize, _: RangeInclusive<f32>, _: &dyn Fn(f32) -> f32| {
            [0., 1.].map(|at| gpui::linear_color_stop(gpui::red(), at))
        };
        let bars = || BarChart::new(0..100).band(|d: &usize| SharedString::from(d.to_string()));
        let single = bars().value(value(1.));
        let stack = [1., 2., 3.]
            .into_iter()
            .fold(bars().stacked(true), |chart, scale| {
                chart
                    .value(value(scale))
                    .fill_gradient(stops)
                    .label(|d| d.to_string())
            });

        struct OneFrame(Option<BarChart<usize, SharedString, f64>>);
        impl gpui::Render for OneFrame {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                div().size_full().children(self.0.take())
            }
        }
        for (chart, values) in [(single, 100), (stack, 300)] {
            reads.set(0);
            cx.add_window_view(|_, _| OneFrame(Some(chart)));
            let reads = reads.get();
            assert!(
                (values..=values * 5).contains(&reads),
                "{reads} for {values}"
            );
        }
    }

    /// A translucent fill is as light or dark as the background behind it.
    #[gpui::test]
    fn a_label_in_a_stack_is_readable_on_a_translucent_fill(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                Theme::change(mode, None, cx);
                let color = cx.theme().chart_1.opacity(0.1);
                let chart = two_series().stacked(true).fill(move |_, _, _, _| color);
                let label = chart.inner_label_color(&layout(&chart)[0][1], bounds(), cx);
                let on_background = readable_color_on(cx.theme().background);
                assert_eq!(label, on_background, "{mode:?}");
            }
        });
    }

    /// Two series: 1 and 3, 2 and -1, 4 and a missing value.
    fn two_series() -> BarChart<(f64, f64), SharedString, f64> {
        BarChart::new([(1., 3.), (2., -1.), (4., f64::NAN)])
            .band(|d: &(f64, f64)| SharedString::from(format!("{}", d.0)))
            .value(|d| d.0)
            .value(|d| d.1)
    }

    #[test]
    fn the_bars_of_a_group_share_its_band() {
        let chart = two_series().max_band_width(px(10.));
        let band_scale = chart.band_scale(bounds()).unwrap();
        // The cap is for each bar, so a group of two may be wider than one bar.
        assert!(band_scale.band_width() > 10.);

        let frames = frames(&chart);
        let [first, second] = [frames[0][0], frames[0][1]];
        let band = band_scale.tick(&"1".into()).unwrap();
        assert_eq!(first.origin.x, band);
        assert!(second.origin.x > first.origin.x + first.size.width);
        assert_eq!(first.size.width, second.size.width);
        let end = second.origin.x + second.size.width;
        assert!((end - band - band_scale.band_width()).abs() < 0.01);
        // Both grow from zero, and a missing value leaves its place empty.
        assert_eq!(bottom(first), bottom(second));
        assert_eq!(frames[2].len(), 1);
    }

    #[test]
    fn stacked_bars_start_where_the_last_one_ends() {
        let chart = two_series().stacked(true).corner_radii(px(4.));
        assert_eq!(chart.data_extent(), (-1., 4.));

        let frames = frames(&chart);
        let [first, second] = [frames[0][0], frames[0][1]];
        assert_eq!(first.origin.x, second.origin.x);
        assert_eq!(bottom(second), first.origin.y);
        assert!((second.size.height - 3. * first.size.height).abs() < 0.01);
        // A negative value hangs below zero, where the positive ones start.
        let [up, down] = [frames[1][0], frames[1][1]];
        assert_eq!(bottom(first), bottom(up));
        assert_eq!(down.origin.y, bottom(up));

        // Only the two ends of a stack are round.
        let radii: Vec<_> = layout(&chart)
            .iter()
            .map(|bars| bars.iter().map(|bar| bar.corner_radii).collect::<Vec<_>>())
            .collect();
        let top = Corners {
            top_left: px(4.),
            top_right: px(4.),
            ..Default::default()
        };
        let bottom = Corners {
            bottom_left: px(4.),
            bottom_right: px(4.),
            ..Default::default()
        };
        assert_eq!(radii[0], [bottom, top]);
        assert_eq!(radii[1], [top, bottom]);
        assert_eq!(radii[2], [Corners::all(px(4.))]);
    }

    /// Bars on both sides of zero leave no side free for a band label, so a
    /// group keeps room for the labels at the low end.
    #[test]
    fn a_group_with_negative_values_keeps_its_band_labels_apart() {
        let gap = |chart: BarChart<(f64, f64), SharedString, f64>| chart.label_axis_gap();
        let labeled = || two_series().label(|d| format!("{}", d.1));

        assert_eq!(gap(two_series()), super::AXIS_GAP);
        assert!(two_series().has_bars_on_both_sides());
        assert_eq!(gap(labeled()), super::AXIS_GAP + super::TEXT_HEIGHT);
        // The labels of a stack are inside it, so none reaches down there.
        assert_eq!(gap(labeled().stacked(true)), super::AXIS_GAP);
        assert_eq!(gap(labeled().label_axis(false)), 0.);

        let single = BarChart::new([1., -2.])
            .band(|d: &f64| format!("{d}"))
            .value(|d: &f64| *d)
            .label(|d| format!("{d}"));
        assert!(!single.has_bars_on_both_sides());
        assert_eq!(single.label_axis_gap(), super::AXIS_GAP);
    }

    #[test]
    fn a_stack_lies_along_a_horizontal_value_axis() {
        let chart = two_series()
            .stacked(true)
            .corner_radii(px(4.))
            .alignment(BarAlignment::Left);
        let frames = frames(&chart);
        let [first, second] = [frames[0][0], frames[0][1]];
        assert_eq!(first.origin.y, second.origin.y);
        assert_eq!(first.origin.x + first.size.width, second.origin.x);
        let radii = layout(&chart)[0][1].corner_radii;
        assert_eq!((radii.top_left, radii.bottom_left), (px(0.), px(0.)));
        assert_eq!((radii.top_right, radii.bottom_right), (px(4.), px(4.)));
    }

    #[gpui::test]
    fn settings_belong_to_the_series_before_them(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let chart = two_series()
            .value(|d| d.0)
            .fill(|_, _, _, _| gpui::red())
            .name("c");
        let names: Vec<_> = chart.series.iter().map(|s| s.name.clone()).collect();
        assert_eq!(names, [None, None, Some("c".into())]);
        cx.update(|cx| {
            let bars = &layout(&chart)[0];
            let colors = [0, 1, 2].map(|ix| chart.bar_color(&bars[ix], bounds(), cx));
            let theme = cx.theme();
            assert_eq!(colors, [theme.chart_2, theme.chart_4, gpui::red()]);
        });
    }

    #[test]
    fn stack_labels_must_fit_in_both_dimensions() {
        // A five-digit label in the test font, in a narrow band.
        assert!(!stack_label_fits(false, 60., 7.5, 30.));
        assert!(!stack_label_fits(true, 60., 7.5, 30.));
        assert!(!stack_label_fits(false, 8., 40., 30.));
        assert!(!stack_label_fits(true, 25., 40., 30.));
        assert!(stack_label_fits(false, 60., 30., 30.));
        assert!(stack_label_fits(true, 60., TEXT_SIZE, 30.));
    }

    #[gpui::test]
    fn negative_horizontal_labels_stay_inside_the_chart(cx: &mut gpui::TestAppContext) {
        let bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(200.), px(120.)));
        cx.add_empty_window().update(|window, cx| {
            let width = measure_text_width(&"-100%".into(), px(TEXT_SIZE), window);
            for alignment in [BarAlignment::Left, BarAlignment::Right] {
                for axis in [true, false] {
                    for grouped in [false, true] {
                        let data = if grouped { [-100., -50.] } else { [-100., 50.] };
                        let mut chart = BarChart::new(data)
                            .band(|v| v.to_string())
                            .value(|v| *v)
                            .label(|v| format!("{v}%"))
                            .alignment(alignment)
                            .label_axis(axis);
                        if grouped {
                            chart = chart.value(|v| *v / 2.);
                        }
                        chart.prepaint(bounds, window, cx);
                        let (scale, _, _) = chart.value_scale(bounds).unwrap();
                        let end = scale.tick(&-100.).unwrap();
                        let room = match alignment {
                            BarAlignment::Left => end,
                            _ => bounds.size.width.as_f32() - end,
                        };
                        assert!(room >= width + TEXT_GAP, "{room} for a {width}px label");
                    }
                }
            }
        });
    }

    #[gpui::test]
    fn an_empty_band_can_still_show_custom_content(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let chart = BarChart::new([0])
            .band(|_| "A")
            .value(|_| f64::NAN)
            .value(|_| f64::NAN);
        cx.add_empty_window().update(|window, cx| {
            let at = point(px(50.), px(40.));
            let state = chart.tooltip_state(at, bounds(), cx).unwrap();
            assert!(chart.tooltip(&state, at, bounds(), window, cx).is_none());
            let chart = chart.tooltip_content(|_, _, _| div().child("No data"));
            assert!(chart.tooltip(&state, at, bounds(), window, cx).is_some());
        });
    }

    /// The value-axis tick labels are centred on their ticks, so the one at
    /// either end of a horizontal chart hangs half a label past the plot
    /// unless the band scale keeps that half clear. Seven digits at the
    /// default size are 42px wide in the test font, 21px each side of a tick
    /// 8px from the edge.
    #[gpui::test]
    fn a_horizontal_value_axis_keeps_its_tick_labels_inside(cx: &mut gpui::TestAppContext) {
        use gpui::{Bounds, point, px, size};

        use crate::plot::Plot as _;

        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(120.)));
        let mut chart = BarChart::new([1234567f64, 2345678.])
            .band(|v| format!("{v}"))
            .value(|v| *v)
            .alignment(BarAlignment::Left)
            .value_axis(true);

        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            // `prepaint` measures the label gaps the rest of the frame reads.
            chart.prepaint(bounds, window, cx);
            let (_, baseline, far) = chart.value_scale(bounds).expect("a value scale");
            let ticks = value_tick_positions(far, baseline, chart.value_tick_count);
            let width = bounds.size.width.as_f32();
            for (label, tick) in chart.value_tick_labels().into_iter().zip(ticks) {
                let half = measure_text_width(&label, px(TEXT_SIZE), window) / 2.;
                assert!(
                    tick - half >= 0.,
                    "{label:?} runs off the left edge at {tick}"
                );
                assert!(
                    tick + half <= width,
                    "{label:?} runs off the right edge at {tick}"
                );
            }
        });
    }
}
