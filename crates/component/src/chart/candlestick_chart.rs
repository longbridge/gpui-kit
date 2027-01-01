use std::{cell::OnceCell, hash::Hash, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, ContentMask, ElementId, Hsla, IntoElement, Pixels, Point,
    SharedString, Size, Window, fill, point, px,
};
use gpui_component_macros::IntoPlot;
use rust_i18n::t;

use crate::{
    ActiveTheme,
    plot::{
        AxisLabelPlacement, Curve, PathCaches, Plot, PlotAppear, PlotAxis, origin_point,
        scale::{PlotValue, Scale, ScaleBand, ScaleLinear},
        shape::Line,
        tooltip::{CrossLine, Tooltip, TooltipState},
    },
};

use super::{
    AXIS_GAP, ChartAppear, MAX_BAND_WIDTH, PointAxes, TooltipContent, ValueExtent,
    build_band_labels, caller_id, hovered_band, labeled_items, reveal_mask,
};

struct PriceLine<Y> {
    name: SharedString,
    color: Hsla,
    values: Vec<Option<Y>>,
}

impl<Y: PlotValue> PriceLine<Y> {
    // The line shape skips missing points, which would join the two sides
    // of a gap. Give it only consecutive points, one run at a time.
    fn segments(
        &self,
        centers: &[Option<f32>],
        scale: &ScaleLinear<Y>,
        mut draw: impl FnMut(&[Point<f32>]),
    ) {
        let mut run = Vec::new();
        for (&x, value) in centers.iter().zip(&self.values) {
            let y = value.and_then(|v| scale.tick(&v)).filter(|v| v.is_finite());
            if let (Some(x), Some(y)) = (x, y) {
                run.push(point(x, y));
            } else {
                if run.len() >= 2 {
                    draw(&run);
                }
                run.clear();
            }
        }
        if run.len() >= 2 {
            draw(&run);
        }
    }
}

#[derive(IntoPlot)]
pub struct CandlestickChart<T, X, Y>
where
    T: 'static,
    X: Eq + Hash + Into<SharedString> + 'static,
    Y: PlotValue,
{
    data: Vec<T>,
    x: Option<Rc<dyn Fn(&T) -> X>>,
    /// This frame's x scale and the width it was prepared for, laid out on
    /// first read. `prepaint` starts it, so the hit test, the highlight band
    /// and the candles of one frame share it; `paint` takes it.
    frame_x_scale: Option<(Pixels, OnceCell<ScaleBand<X>>)>,
    open: Option<Rc<dyn Fn(&T) -> Y>>,
    high: Option<Rc<dyn Fn(&T) -> Y>>,
    low: Option<Rc<dyn Fn(&T) -> Y>>,
    close: Option<Rc<dyn Fn(&T) -> Y>>,
    lines: Vec<PriceLine<Y>>,
    tick_margin: usize,
    body_width_ratio: f32,
    max_band_width: Pixels,
    x_axis: bool,
    grid: bool,
    y_domain: Option<(Y, Y)>,
    axes: PointAxes,
    bullish: Option<Hsla>,
    bearish: Option<Hsla>,
    id: ElementId,
    accessibility_label: Option<SharedString>,
    interactive: bool,
    appear: ChartAppear,
    tooltip_content: TooltipContent<T>,
}

impl<T, X, Y> CandlestickChart<T, X, Y>
where
    X: Eq + Hash + Into<SharedString> + 'static,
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
            frame_x_scale: None,
            open: None,
            high: None,
            low: None,
            close: None,
            lines: Vec::new(),
            tick_margin: 1,
            body_width_ratio: 0.8,
            max_band_width: px(MAX_BAND_WIDTH),
            x_axis: true,
            grid: true,
            y_domain: None,
            axes: PointAxes::default(),
            bullish: None,
            bearish: None,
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
    /// The layer is the hitbox under the cursor and what it drives: a highlight
    /// band marks the hovered candle, and a tooltip shows its open, high, low and
    /// close. Turn it off for a chart that only decorates, or one an element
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

    /// Set the hover tooltip's title for a datum, instead of its x value.
    pub fn tooltip_title(mut self, title: impl Fn(&T) -> SharedString + 'static) -> Self {
        self.tooltip_content.set_title(title);
        self
    }

    /// Set the text of each tooltip row's value; the raw number by default.
    ///
    /// The closure receives the datum, the row's index and its value. Open,
    /// high, low and close are 0 to 3. Lines start at 4 in the order added.
    /// A missing line has no row and leaves later indices unchanged.
    pub fn tooltip_value(
        mut self,
        value: impl Fn(&T, usize, f64) -> SharedString + 'static,
    ) -> Self {
        self.tooltip_content.set_value(value);
        self
    }

    /// Color each tooltip row's value, such as green or red by its sign; the
    /// tooltip's text color by default.
    ///
    /// The closure receives the same arguments as
    /// [`tooltip_value`](Self::tooltip_value).
    pub fn tooltip_value_color<H>(mut self, color: impl Fn(&T, usize, f64) -> H + 'static) -> Self
    where
        H: Into<Hsla>,
    {
        self.tooltip_content.set_value_color(color);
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

    pub fn x(mut self, x: impl Fn(&T) -> X + 'static) -> Self {
        self.x = Some(Rc::new(x));
        self
    }

    pub fn open(mut self, open: impl Fn(&T) -> Y + 'static) -> Self {
        self.open = Some(Rc::new(open));
        self
    }

    pub fn high(mut self, high: impl Fn(&T) -> Y + 'static) -> Self {
        self.high = Some(Rc::new(high));
        self
    }

    pub fn low(mut self, low: impl Fn(&T) -> Y + 'static) -> Self {
        self.low = Some(Rc::new(low));
        self
    }

    pub fn close(mut self, close: impl Fn(&T) -> Y + 'static) -> Self {
        self.close = Some(Rc::new(close));
        self
    }

    /// Draw a line through the candle centers using prices supplied by the app.
    ///
    /// Call once per line. Each finite price extends the shared scale as
    /// needed and appears under `name` in the tooltip. Return `None` before
    /// a series starts or to leave a gap. Non-finite values also leave gaps.
    /// An isolated price still affects the scale and tooltip, but has no
    /// adjacent price to draw a segment to.
    pub fn line(
        mut self,
        name: impl Into<SharedString>,
        color: impl Into<Hsla>,
        value: impl Fn(&T) -> Option<Y>,
    ) -> Self {
        // Read each sample once for the scale, stroke and tooltip.
        let values = self
            .data
            .iter()
            .map(|d| value(d).filter(|v| v.to_f64().is_some_and(f64::is_finite)))
            .collect();
        self.lines.push(PriceLine {
            name: name.into(),
            color: color.into(),
            values,
        });
        self
    }

    pub fn tick_margin(mut self, tick_margin: usize) -> Self {
        self.tick_margin = tick_margin;
        self
    }

    pub fn body_width_ratio(mut self, ratio: f32) -> Self {
        self.body_width_ratio = ratio;
        self
    }

    /// Keep every candle's band at most `width` wide, so a few candles across
    /// a wide chart stay narrow.
    ///
    /// Default is 30px.
    pub fn max_band_width(mut self, width: impl Into<Pixels>) -> Self {
        self.max_band_width = width.into();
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

    /// Pin the y axis to `min..=max` instead of fitting the quotes and price
    /// lines.
    ///
    /// Keeps the 10px headroom above `max`, and clips candles and price lines
    /// to the plot area so values outside the range stop at its edge. Nothing
    /// is drawn when `min` equals `max`.
    pub fn y_domain(mut self, min: Y, max: Y) -> Self {
        self.y_domain = Some((min, max));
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

    /// Set the color of a candle that closed above its open.
    ///
    /// Defaults to the theme's `chart.bullish` color. Markets that read a rise
    /// as red set this and [`Self::bearish`] the other way round.
    pub fn bullish(mut self, color: impl Into<Hsla>) -> Self {
        self.bullish = Some(color.into());
        self
    }

    /// Set the color of a candle that closed at or below its open.
    ///
    /// Defaults to the theme's `chart.bearish` color.
    pub fn bearish(mut self, color: impl Into<Hsla>) -> Self {
        self.bearish = Some(color.into());
        self
    }

    fn has_quote(&self, d: &T) -> bool {
        [&self.open, &self.high, &self.low, &self.close]
            .iter()
            .all(|read| {
                read.as_ref()
                    .and_then(|f| f(d).to_f64())
                    .is_some_and(f64::is_finite)
            })
    }

    /// The candle colors, `(bullish, bearish)`, set or from the theme.
    fn candle_colors(&self, cx: &App) -> (Hsla, Hsla) {
        (
            self.bullish.unwrap_or(cx.theme().chart_bullish),
            self.bearish.unwrap_or(cx.theme().chart_bearish),
        )
    }

    /// The band scale along the x axis. Shared by `paint` and `tooltip_state` so
    /// the candles and the hover band stay aligned.
    fn x_scale(&self, bounds: Bounds<Pixels>) -> Option<ScaleBand<X>> {
        let x_fn = self.x.as_ref()?;
        if self.has_degenerate_y_domain() {
            return None;
        }
        let left = self.axes.plot_left();
        let right = bounds.size.width.as_f32().max(left);
        Some(
            ScaleBand::new(self.data.iter().map(|v| x_fn(v)), [left, right])
                .max_band_width(self.max_band_width.as_f32())
                .padding_inner(0.4)
                .padding_outer(0.2),
        )
    }

    /// Read the x scale for `bounds`: this frame's, laid out on first read,
    /// when `prepaint` prepared one at the same width, or else a fresh one.
    fn with_x_scale<R>(
        &self,
        bounds: Bounds<Pixels>,
        read: impl FnOnce(&ScaleBand<X>) -> R,
    ) -> Option<R> {
        match &self.frame_x_scale {
            Some((width, scale)) if *width == bounds.size.width => {
                if scale.get().is_none() {
                    let _ = scale.set(self.x_scale(bounds)?);
                }
                scale.get().map(read)
            }
            _ => self.x_scale(bounds).map(|x| read(&x)),
        }
    }

    /// The height of the plot area above the x-axis labels.
    fn plot_height(&self, bounds: Bounds<Pixels>) -> f32 {
        bounds.size.height.as_f32() - if self.x_axis { AXIS_GAP } else { 0. }
    }

    /// Collect the min/max bounds from all complete quotes in `self.data`.
    fn quote_prices(&self) -> Option<impl Iterator<Item = Y>> {
        let (open_fn, high_fn, low_fn, close_fn) = (
            self.open.as_ref()?,
            self.high.as_ref()?,
            self.low.as_ref()?,
            self.close.as_ref()?,
        );
        Some(quote_bounds(
            self.data
                .iter()
                .map(|d| [high_fn(d), low_fn(d), open_fn(d), close_fn(d)]),
        ))
    }

    fn y_scale_and_extent(
        &self,
        prices: impl Iterator<Item = Y>,
        height: f32,
    ) -> (ScaleLinear<Y>, Option<ValueExtent>) {
        let (top, bottom) = self.axes.y_padding;
        let mut lo: Option<(Y, f64)> = None;
        let mut hi: Option<(Y, f64)> = None;
        let mut observe = |v: Y| {
            let Some(f) = v.to_f64().filter(|f| f.is_finite()) else {
                return;
            };
            lo = Some(match lo {
                Some((cur, cur_f)) if cur_f <= f => (cur, cur_f),
                _ => (v, f),
            });
            hi = Some(match hi {
                Some((cur, cur_f)) if cur_f >= f => (cur, cur_f),
                _ => (v, f),
            });
        };

        if let Some((min, max)) = self.y_domain {
            observe(min);
            observe(max);
        } else {
            for v in prices {
                observe(v);
            }
            for line in &self.lines {
                for v in line.values.iter().flatten().copied() {
                    observe(v);
                }
            }
        }

        match (lo, hi) {
            (Some((lo_y, lo_f)), Some((hi_y, hi_f))) if lo_f < hi_f => {
                let extent = ValueExtent::new(lo_f, hi_f, height - bottom, top);
                (
                    ScaleLinear::new([lo_y, hi_y], [height - bottom, top]),
                    Some(extent),
                )
            }
            _ => (ScaleLinear::new([], [height - bottom, top]), None),
        }
    }

    fn resolve_y_scale(&self, height: f32) -> (ScaleLinear<Y>, Option<ValueExtent>) {
        if self.y_domain.is_some() {
            self.y_scale_and_extent(std::iter::empty(), height)
        } else if let Some(prices) = self.quote_prices() {
            self.y_scale_and_extent(prices, height)
        } else {
            let (top, bottom) = self.axes.y_padding;
            (ScaleLinear::new([], [height - bottom, top]), None)
        }
    }

    fn has_degenerate_y_domain(&self) -> bool {
        let Some((min, max)) = self.y_domain else {
            return false;
        };
        match (min.to_f64(), max.to_f64()) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() => a == b,
            _ => true,
        }
    }

    #[cfg(test)]
    fn y_scale(&self, prices: impl Iterator<Item = Y>, height: f32) -> ScaleLinear<Y> {
        self.y_scale_and_extent(prices, height).0
    }
}

/// Keep both price bounds from complete quotes, then include any lines.
fn quote_bounds<Y: PlotValue>(quotes: impl IntoIterator<Item = [Y; 4]>) -> impl Iterator<Item = Y> {
    let mut extent: Option<(Y, Y)> = None;
    for values in quotes {
        if !values
            .iter()
            .all(|v| v.to_f64().is_some_and(f64::is_finite))
        {
            continue;
        }
        for v in values {
            extent = Some(match extent {
                None => (v, v),
                Some((lo, hi)) => (if v < lo { v } else { lo }, if v > hi { v } else { hi }),
            });
        }
    }
    extent.into_iter().flat_map(|(lo, hi)| [lo, hi])
}

impl<T, X, Y> Plot for CandlestickChart<T, X, Y>
where
    X: Eq + Hash + Into<SharedString> + 'static,
    Y: PlotValue,
{
    fn prepaint(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        // Measure the outside y-label gutter before the x scale is laid out
        // past it. When outside labels are off, keep prepaint lazy with no
        // data traversal.
        if self.axes.y_axis && self.axes.y_axis_label_placement == AxisLabelPlacement::Outside {
            let height = self.plot_height(bounds);
            if let Some(extent) = self.resolve_y_scale(height).1 {
                self.axes.measure_y_labels(extent, height, window);
            } else {
                self.axes.reset_y_label_gap();
            }
        }
        // Lay the scale out only when read: a frame without hover leaves it to
        // `paint`, and a prepaint that is retried does not traverse the data.
        self.frame_x_scale = Some((bounds.size.width, OnceCell::new()));
        vec![]
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let frame_x_scale = self.frame_x_scale.take();
        let (Some(x_fn), Some(open_fn), Some(high_fn), Some(low_fn), Some(close_fn)) = (
            self.x.as_ref(),
            self.open.as_ref(),
            self.high.as_ref(),
            self.low.as_ref(),
            self.close.as_ref(),
        ) else {
            return;
        };

        let height = self.plot_height(bounds);

        // X scale: the one hover laid out this frame, if it did.
        let Some(x) = frame_x_scale
            .filter(|(width, _)| *width == bounds.size.width)
            .and_then(|(_, x)| x.into_inner())
            .or_else(|| self.x_scale(bounds))
        else {
            return;
        };
        let band_width = x.band_width();

        // Y scale
        let (y, extent) = self.resolve_y_scale(height);

        // Draw X axis
        // The axis runs under the plot only, clear of a value-axis gutter, so
        // its labels shift back by the gutter the x scale already includes.
        let left = self.axes.plot_left();
        let axis_bounds = Bounds {
            origin: bounds.origin + point(px(left), px(0.)),
            size: Size::new(
                (bounds.size.width - px(left)).max(px(0.)),
                bounds.size.height,
            ),
        };
        let mut axis = PlotAxis::new().stroke(cx.theme().border);
        if self.x_axis {
            let labels = build_band_labels(
                &self.data,
                x_fn.as_ref(),
                &x,
                band_width,
                &labeled_items(self.data.len(), None, self.tick_margin),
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

        // Draw grid
        if self.grid {
            self.axes.paint_grid(bounds, height, window, cx);
        }

        // Draw candlesticks
        let (bullish, bearish) = self.candle_colors(cx);
        let origin = bounds.origin;
        let x_fn = x_fn.clone();
        let open_fn = open_fn.clone();
        let high_fn = high_fn.clone();
        let low_fn = low_fn.clone();
        let close_fn = close_fn.clone();

        let mask = self.y_domain.is_some().then(|| ContentMask {
            bounds: self.axes.plot_bounds(bounds, height),
        });
        // The candles draw in from the left under a mask.
        let reveal = reveal_mask(bounds, left, self.appear.get().progress());
        let candles = |window: &mut Window| {
            let mut centers = (!self.lines.is_empty()).then(|| vec![None; self.data.len()]);
            for (index, d) in self.data.iter().enumerate() {
                let x_tick = x.tick(&x_fn(d));
                let Some(x_tick) = x_tick else {
                    continue;
                };
                let center_x = x_tick + band_width / 2.;
                if let Some(centers) = &mut centers {
                    centers[index] = Some(center_x);
                }

                // Get OHLC values for the current data point
                let open = open_fn(d);
                let high = high_fn(d);
                let low = low_fn(d);
                let close = close_fn(d);

                // Convert values to pixel coordinates
                let open_y = y.tick(&open);
                let high_y = y.tick(&high);
                let low_y = y.tick(&low);
                let close_y = y.tick(&close);

                let (Some(open_y), Some(high_y), Some(low_y), Some(close_y)) =
                    (open_y, high_y, low_y, close_y)
                else {
                    continue;
                };

                if ![open_y, high_y, low_y, close_y]
                    .into_iter()
                    .all(f32::is_finite)
                {
                    continue;
                }

                // Determine if bullish (close > open) or bearish (close < open)
                let is_bullish = close > open;
                let color = if is_bullish { bullish } else { bearish };

                // Calculate candlestick body dimensions
                let body_width = band_width * self.body_width_ratio;
                let body_left = center_x - body_width / 2.;
                let body_right = center_x + body_width / 2.;

                // Draw wick (high to low line): a 1px quad, so no stroke to tessellate.
                let (wick_top, wick_bottom) = (high_y.min(low_y), high_y.max(low_y));
                let wick_bounds = Bounds::from_corners(
                    origin_point(px(center_x - 0.5), px(wick_top), origin),
                    origin_point(px(center_x + 0.5), px(wick_bottom), origin),
                );
                window.paint_quad(fill(wick_bounds, color));

                // Draw body (open to close rectangle)
                // For bullish: top is close, bottom is open
                // For bearish: top is open, bottom is close
                let (mut top, mut bottom) = if is_bullish {
                    (close_y, open_y)
                } else {
                    (open_y, close_y)
                };
                // A candle that closes at its open still marks that price, and
                // one that never moved has nothing else to show.
                if bottom - top < 1. {
                    let middle = (top + bottom) / 2.;
                    (top, bottom) = (middle - 0.5, middle + 0.5);
                }

                let body_bounds = Bounds::from_corners(
                    origin_point(px(body_left), px(top), origin),
                    origin_point(px(body_right), px(bottom), origin),
                );

                window.paint_quad(fill(body_bounds, color));
            }
            centers
        };
        // In one layer the candles share a draw order, so GPUI does not look
        // one up for each of their quads.
        window.with_content_mask(mask, |window| {
            window.with_content_mask(reveal, |window| {
                #[cfg(feature = "gpui-fast")]
                let centers = window.paint_layer(bounds, candles);
                #[cfg(not(feature = "gpui-fast"))]
                let centers = window.paint_layer(candles);
                if let Some(centers) = centers {
                    let caches = PathCaches::for_paint("candle-lines", window, cx);
                    caches.update(cx, |caches, _| {
                        let mut slot = 0;
                        for line in &self.lines {
                            line.segments(&centers, &y, |points| {
                                Line::new()
                                    .data(points.iter().copied())
                                    .x(|p| Some(p.x))
                                    .y(|p| Some(p.y))
                                    .curve(Curve::Linear)
                                    .stroke(line.color)
                                    .stroke_width(2.)
                                    .paint_cached(&bounds, caches.slot(slot), window);
                                slot += 1;
                            });
                        }
                    });
                }
            });
        });

        if let Some(extent) = extent {
            self.axes.paint_y_labels(extent, bounds, height, window, cx);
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
        let x_fn = self.x.as_ref()?;
        if self.has_degenerate_y_domain() {
            return None;
        }

        // Ignore the x-axis and y-axis label gutters so hovering the labels
        // doesn't show a tooltip.
        if position.y.as_f32() > self.plot_height(bounds)
            || position.x.as_f32() < self.axes.plot_left()
        {
            return None;
        }

        self.with_x_scale(bounds, |x| {
            let (index, center) = hovered_band(&self.data, x_fn.as_ref(), x, position.x.as_f32())?;
            if !self.has_quote(&self.data[index]) {
                return None;
            }

            Some(TooltipState::new(
                index,
                point(px(center), position.y),
                vec![],
            ))
        })?
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let (x_fn, open_fn, high_fn, low_fn, close_fn) = (
            self.x.as_ref()?,
            self.open.as_ref()?,
            self.high.as_ref()?,
            self.low.as_ref()?,
            self.close.as_ref()?,
        );
        let d = self.data.get(state.index)?;
        let (open, close) = (open_fn(d), close_fn(d));
        let (bullish, bearish) = self.candle_colors(cx);
        let color = if close > open { bullish } else { bearish };

        // Highlight the hovered candle with a translucent band the width of its
        // slot, which glides between candles, confined to the plot area above the
        // axis labels.
        let band_width = self.with_x_scale(bounds, ScaleBand::band_width)?;
        let cross_line = CrossLine::new(state.cross_line)
            .span(0., self.plot_height(bounds))
            .band(px(band_width));

        let tooltip = Tooltip::new(cursor, bounds.size)
            .gap(px(8.))
            .cross_line(cross_line);
        let mut tooltip = self.tooltip_content.apply(
            tooltip,
            d,
            || Some(x_fn(d).into()),
            || {
                [
                    (t!("Chart.open"), open),
                    (t!("Chart.high"), high_fn(d)),
                    (t!("Chart.low"), low_fn(d)),
                    (t!("Chart.close"), close),
                ]
                .into_iter()
                .map(|(label, value)| Some((color, label.to_string().into(), value.to_f64()?)))
                .collect::<Option<Vec<_>>>()
            },
            window,
            cx,
        )?;

        if self.tooltip_content.content.is_none() {
            for (ix, line) in self.lines.iter().enumerate() {
                if let Some(value) = line.values[state.index].and_then(|v| v.to_f64()) {
                    tooltip = self.tooltip_content.row(
                        tooltip,
                        d,
                        4 + ix,
                        (line.color, line.name.clone(), value),
                    );
                }
            }
        }
        Some(tooltip.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{Context, Render, Styled as _, TestAppContext, VisualTestContext, canvas, size};

    use super::*;

    const CANDLES: usize = 30;

    type Chart = CandlestickChart<usize, SharedString, f64>;

    fn chart(x_reads: Rc<Cell<usize>>) -> Chart {
        CandlestickChart::new(0..CANDLES)
            .x(move |i| {
                x_reads.set(x_reads.get() + 1);
                SharedString::from(i.to_string())
            })
            .open(|i| *i as f64)
            .high(|i| *i as f64 + 2.)
            .low(|i| *i as f64 - 1.)
            .close(|i| *i as f64 + 1.)
            .appear(false)
    }

    /// Counts the reads of the chart's x and of its tooltip title.
    struct Candles {
        x_reads: Rc<Cell<usize>>,
        titles: Rc<Cell<usize>>,
    }

    #[test]
    fn the_price_scale_includes_every_line_and_ignores_missing_samples() {
        let chart = chart(Rc::new(Cell::new(0)))
            .line("Upper", gpui::red(), |i| match i {
                1 => Some(130.),
                2 => Some(f64::INFINITY),
                _ => None,
            })
            .line("Lower", gpui::blue(), |i| {
                Some(if *i == 0 { f64::NAN } else { 70. })
            });
        let y = chart.y_scale([90., 110.].into_iter(), 130.);
        assert_eq!(y.tick(&130.), Some(10.));
        assert_eq!(y.tick(&100.), Some(70.));
        assert_eq!(y.tick(&70.), Some(130.));
        assert_eq!(chart.lines[0].values[2], None);
        assert_eq!(chart.lines[1].values[0], None);
        chart.lines[0].segments(&[Some(5.), Some(15.), Some(25.)], &y, |_| {
            panic!("an isolated price has no segment")
        });
    }

    #[gpui::test]
    fn a_missing_line_keeps_the_next_tooltip_index(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        let rows = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = rows.clone();
        let chart = chart(Rc::new(Cell::new(0)))
            .line("First", gpui::red(), |_| None)
            .line("Second", gpui::blue(), |i| (*i == 0).then_some(42.))
            .tooltip_value(move |_, ix, value| {
                seen.borrow_mut().push((ix, value));
                value.to_string().into()
            });
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(100.)));
        let cursor = point(px(5.), px(20.));
        cx.update(|window, cx| {
            let state = chart.tooltip_state(cursor, bounds, cx).unwrap();
            chart.tooltip(&state, cursor, bounds, window, cx).unwrap();
            let i = state.index as f64;
            assert_eq!(
                *rows.borrow(),
                [(0, i), (1, i + 2.), (2, i - 1.), (3, i + 1.), (5, 42.)]
            );
            rows.borrow_mut().clear();
            let custom = chart.tooltip_content(|_, _, _| gpui::div());
            custom.tooltip(&state, cursor, bounds, window, cx).unwrap();
            assert!(rows.borrow().is_empty());
        });
    }

    #[gpui::test]
    fn a_line_starts_at_the_first_price_and_breaks_at_gaps(cx: &mut TestAppContext) {
        struct View;
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                CandlestickChart::new(0..7usize)
                    .x(|i| SharedString::from(i.to_string()))
                    .open(|_| 10.)
                    .high(|_| 14.)
                    .low(|_| 6.)
                    .close(|_| 12.)
                    .bullish(gpui::rgb(0x247b51))
                    .line("Average", gpui::blue(), |i| match i {
                        0 => None,
                        3 => Some(f64::NAN),
                        6 => Some(f64::INFINITY),
                        _ => Some(11.),
                    })
                    .grid(false)
                    .x_axis(false)
                    .interactive(false)
                    .appear(false)
            }
        }
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| View);
        cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            let candles: Vec<_> = window
                .painted_quads()
                .into_iter()
                .filter(|q| q.background == gpui::Background::from(gpui::rgb(0x247b51)))
                .step_by(2)
                .collect();
            assert_eq!(candles.len(), 7);
            let mut paints = Vec::new();
            for path in &window.rendered_scene().paths {
                path.append_to(&mut paints, &mut vec![], &mut vec![]);
            }
            paints.retain(|p| p.color == gpui::Background::from(gpui::blue()));
            paints.sort_by(|a, b| a.bounds.origin.x.0.total_cmp(&b.bounds.origin.x.0));
            assert_eq!(paints.len(), 2);
            for (stroke, start) in paints.iter().zip([1, 4]) {
                let left = candles[start].bounds.center().x.0;
                let right = candles[start + 1].bounds.center().x.0;
                assert!((stroke.bounds.origin.x.0 - left).abs() < 1.);
                assert!((stroke.bounds.right().0 - right).abs() < 1.);
            }
        });
    }

    #[gpui::test]
    fn a_candle_that_closes_at_its_open_still_marks_the_price(cx: &mut TestAppContext) {
        struct View;
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                // One that moved, one back at its open, one that never traded
                // away from a single price.
                CandlestickChart::new([
                    [10., 14., 6., 12.],
                    [10., 14., 6., 10.],
                    [10., 10., 10., 10.],
                ])
                .x(|d| SharedString::from(format!("{d:?}")))
                .open(|d| d[0])
                .high(|d| d[1])
                .low(|d| d[2])
                .close(|d| d[3])
                .bullish(gpui::rgb(0x247b51))
                .bearish(gpui::rgb(0xbd3944))
                .grid(false)
                .x_axis(false)
                .interactive(false)
                .appear(false)
            }
        }
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| View);
        cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            let color = gpui::Background::from(gpui::rgb(0xbd3944));
            let bodies: Vec<_> = window
                .painted_quads()
                .into_iter()
                .filter(|q| q.background == color && q.bounds.size.width.0 > 2.)
                .map(|q| q.bounds)
                .collect();
            assert_eq!(bodies.len(), 2);
            for body in &bodies {
                assert!(body.size.height.0 >= 1., "{body:?}");
            }
            assert_eq!(bodies[0].origin.y, bodies[1].origin.y);
        });
    }

    impl Render for Candles {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let titles = self.titles.clone();
            chart(self.x_reads.clone()).tooltip_title(move |i| {
                titles.set(titles.get() + 1);
                SharedString::from(i.to_string())
            })
        }
    }

    #[test]
    fn an_incomplete_quote_cannot_stretch_the_price_scale() {
        let valid = [[102., 98., 99., 101.], [108., 100., 101., 107.]];
        let missing_high = [f64::NAN, 10., 90., 100.];
        let missing_close = [1_000., 90., 100., f64::INFINITY];
        let chart = chart(Rc::new(Cell::new(0)));
        let scale = chart.y_scale(
            quote_bounds([missing_high, valid[0], missing_close, valid[1]]),
            110.,
        );
        assert_eq!(scale.tick(&98.), Some(110.));
        assert_eq!(scale.tick(&103.), Some(60.));
        assert_eq!(scale.tick(&108.), Some(10.));
        assert_eq!(
            chart
                .y_scale(quote_bounds([missing_high, missing_close]), 110.)
                .tick(&98.),
            None
        );
    }

    #[gpui::test]
    fn an_incomplete_quote_has_no_tooltip(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let bounds = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(100.)));
            let chart = chart(Rc::new(Cell::new(0)))
                .high(|i| if *i == 10 { f64::NAN } else { *i as f64 + 2. });
            let x = chart.x_scale(bounds).unwrap();
            for i in [9, 10, 11] {
                let left = x.tick(&SharedString::from(i.to_string())).unwrap();
                let at = point(px(left + x.band_width() / 2.), px(30.));
                let hit = chart.tooltip_state(at, bounds, cx);
                assert_eq!(hit.is_some(), i != 10);
            }
        });
    }

    #[gpui::test]
    fn a_repeated_band_does_not_steal_the_next_candles_tooltip(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let bounds = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(100.)));
            for missing in [false, true] {
                let chart: Chart = CandlestickChart::new(0..3usize)
                    .x(|i| SharedString::from(["A", "A", "B"][*i]))
                    .open(|_| 2.)
                    .high(move |i| if missing && *i == 1 { f64::NAN } else { 4. })
                    .low(|_| 1.)
                    .close(|_| 3.);
                let x = chart.x_scale(bounds).unwrap();
                let center = x.tick(&SharedString::from("B")).unwrap() + x.band_width() / 2.;
                let hit = chart
                    .tooltip_state(point(px(center), px(30.)), bounds, cx)
                    .unwrap();
                assert_eq!(hit.index, 2);
                assert_eq!(hit.cross_line.x, px(center));
            }
        });
    }

    /// The pointer anywhere on a candle hovers that candle, up to its right edge.
    #[gpui::test]
    fn hover_resolves_to_the_candle_under_the_pointer(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let chart = chart(Rc::new(Cell::new(0)));
            let bounds = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(100.)));
            let x = chart.x_scale(bounds).unwrap();
            let left = x.tick(&SharedString::from("10")).unwrap();
            let hovered = |offset: f32| {
                chart
                    .tooltip_state(point(px(left + offset), px(40.)), bounds, cx)
                    .map(|state| state.index)
            };
            assert_eq!(hovered(0.5), Some(10));
            assert_eq!(hovered(x.band_width() - 0.5), Some(10));
        });
    }

    /// Hovering a candle shows its tooltip without another pass over the
    /// data: the hit test, the highlight band and the candles share one scale.
    #[gpui::test]
    fn hover_lays_the_x_scale_out_once_a_frame(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            // Hover shows and hides at once, so no frame is caught mid-fade.
            gpui_base::Theme::global_mut(cx).plot = gpui_base::PlotTheme::new();
        });
        let x_reads = Rc::new(Cell::new(0));
        let titles = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view(|_, _| Candles {
            x_reads: x_reads.clone(),
            titles: titles.clone(),
        });
        let reads_in_a_frame = |cx: &mut VisualTestContext| {
            let before = x_reads.get();
            cx.update(crate::test_redraw);
            x_reads.get() - before
        };

        cx.simulate_mouse_move(point(px(-10.), px(-10.)), None, Default::default());
        let still = reads_in_a_frame(cx);
        assert_eq!(titles.get(), 0, "nothing is hovered");

        cx.simulate_mouse_move(point(px(200.), px(100.)), None, Default::default());
        let titles_before = titles.get();
        let hovered = reads_in_a_frame(cx);
        assert_eq!(titles.get() - titles_before, 1, "a candle's tooltip shows");
        assert_eq!(
            hovered,
            still + 2,
            "hover reads x only for the hovered datum's tick and fallback title, not another scale"
        );
    }

    /// `prepaint` starts an empty slot without traversing the data, a retried
    /// `prepaint` clears any earlier scale, and `paint` consumes the slot.
    #[gpui::test]
    fn frame_x_scale_is_lazy_in_prepaint_and_consumed_by_paint(cx: &mut TestAppContext) {
        struct Harness {
            ran: Rc<Cell<bool>>,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let ran = self.ran.clone();
                canvas(
                    move |bounds, window, cx| {
                        let reads = Rc::new(Cell::new(0));
                        let mut chart = chart(reads.clone()).x_axis(false).grid(false);

                        chart.prepaint(bounds, window, cx);
                        assert_eq!(reads.get(), 0, "prepaint alone does not traverse the data");
                        assert!(
                            chart
                                .frame_x_scale
                                .as_ref()
                                .is_some_and(|(_, scale)| scale.get().is_none())
                        );

                        let state = chart
                            .tooltip_state(point(px(150.), px(40.)), bounds, cx)
                            .expect("cursor is over the plot");
                        assert_eq!(reads.get(), CANDLES + 1);
                        let _ = chart
                            .tooltip(&state, point(px(150.), px(40.)), bounds, window, cx)
                            .expect("tooltip builds from the shared scale");
                        assert_eq!(reads.get(), CANDLES + 2, "tooltip reuses the cached scale");

                        // A retried prepaint resets the slot without traversing the data.
                        reads.set(0);
                        chart.prepaint(bounds, window, cx);
                        assert_eq!(reads.get(), 0);
                        (chart, reads)
                    },
                    move |bounds, (mut chart, reads), window, cx| {
                        chart.paint(bounds, window, cx);
                        assert_eq!(reads.get(), CANDLES * 2, "paint lays out once and draws");
                        assert!(chart.frame_x_scale.is_none(), "paint consumes the slot");
                        ran.set(true);
                    },
                )
                .size(px(300.))
            }
        }

        cx.update(crate::init);
        let ran = Rc::new(Cell::new(false));
        let (_, cx) = cx.add_window_view(|_, _| Harness { ran: ran.clone() });
        cx.update(crate::test_redraw);
        assert!(ran.get());
    }

    /// A scale prepared at one width never answers for another, so hit testing
    /// and painting at a new width match a chart that was never prepared.
    #[gpui::test]
    fn a_prepared_x_scale_serves_only_its_width(cx: &mut TestAppContext) {
        struct Harness {
            ran: Rc<Cell<bool>>,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let ran = self.ran.clone();
                canvas(
                    move |_, window, cx| {
                        let unused = || Rc::new(Cell::new(0));
                        let narrow = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));
                        let wide = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(100.)));
                        let cursor = point(px(90.), px(10.));
                        let mut prepared = chart(unused());
                        prepared.prepaint(narrow, window, cx);
                        let hit = |chart: &Chart, bounds| {
                            chart
                                .tooltip_state(cursor, bounds, cx)
                                .map(|state| (state.index, state.cross_line))
                        };

                        // Lay the narrow scale out first, so a stale one would be at hand.
                        let at_narrow = hit(&prepared, narrow);
                        let at_wide = hit(&prepared, wide);
                        assert_ne!(at_narrow, at_wide);
                        assert_eq!(at_wide, hit(&chart(unused()), wide));
                        (prepared, wide)
                    },
                    move |_, (mut prepared, wide), window, cx| {
                        prepared.paint(wide, window, cx);
                        assert!(prepared.frame_x_scale.is_none());
                        ran.set(true);
                    },
                )
                .size(px(300.))
            }
        }

        cx.update(crate::init);
        let ran = Rc::new(Cell::new(false));
        let (_, cx) = cx.add_window_view(|_, _| Harness { ran: ran.clone() });
        cx.update(crate::test_redraw);
        assert!(ran.get());
    }

    #[test]
    fn y_domain_pins_the_price_scale_and_extent() {
        let base = chart(Rc::new(Cell::new(0))).y_domain(80., 120.);
        let (scale, extent) = base.y_scale_and_extent([0., 500.].into_iter(), 110.);
        let extent = extent.expect("finite domain produces extent");
        assert_eq!(scale.tick(&80.), Some(110.));
        assert_eq!(scale.tick(&100.), Some(60.));
        assert_eq!(scale.tick(&120.), Some(10.));
        assert_eq!(extent.value_at(110.), 80.);
        assert_eq!(extent.value_at(10.), 120.);
        assert!((extent.value_at(0.) - 124.).abs() < 1e-4);

        // Reversed bounds still map the lower value to the bottom.
        let reversed = chart(Rc::new(Cell::new(0))).y_domain(120., 80.);
        let (scale, extent) = reversed.y_scale_and_extent(std::iter::empty(), 110.);
        assert_eq!(scale.tick(&80.), Some(110.));
        assert_eq!(scale.tick(&120.), Some(10.));
        assert_eq!(extent.unwrap().value_at(110.), 80.);

        // Equal or non-finite bounds produce a flat scale with no extent and draw nothing.
        let flat = chart(Rc::new(Cell::new(0))).y_domain(100., 100.);
        let (scale, extent) = flat.y_scale_and_extent(std::iter::empty(), 110.);
        assert_eq!(scale.tick(&100.), None);
        assert!(extent.is_none());

        let half_nan = chart(Rc::new(Cell::new(0))).y_domain(100., f64::NAN);
        let (scale, extent) = half_nan.y_scale_and_extent(std::iter::empty(), 110.);
        assert_eq!(scale.tick(&100.), None);
        assert!(extent.is_none());

        // No finite quotes and no domain produce no extent, so no bogus labels are painted.
        let empty = chart(Rc::new(Cell::new(0)));
        let (scale, extent) = empty.y_scale_and_extent([f64::NAN, f64::INFINITY].into_iter(), 110.);
        assert_eq!(scale.tick(&100.), None);
        assert!(extent.is_none());
    }

    #[gpui::test]
    fn outside_y_axis_auto_fits_quotes_and_lines_and_reserves_gutter(cx: &mut TestAppContext) {
        let prepaint_labels = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let paint_labels = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let gutter = Rc::new(Cell::new(0f32));
        let chart_left = Rc::new(Cell::new(px(0.)));
        let hovered_center = Rc::new(Cell::new(0f32));

        struct Harness {
            prepaint_labels: Rc<std::cell::RefCell<Vec<String>>>,
            paint_labels: Rc<std::cell::RefCell<Vec<String>>>,
            gutter: Rc<Cell<f32>>,
            chart_left: Rc<Cell<Pixels>>,
            hovered_center: Rc<Cell<f32>>,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen_prepaint = self.prepaint_labels.clone();
                let seen_paint = self.paint_labels.clone();
                let gutter = self.gutter.clone();
                let chart_left = self.chart_left.clone();
                let hovered_center = self.hovered_center.clone();
                canvas(
                    move |bounds, window, cx| {
                        seen_prepaint.borrow_mut().clear();
                        let active = Rc::new(std::cell::RefCell::new(seen_prepaint.clone()));
                        let active_for_fmt = active.clone();
                        // No y_domain: auto-fit must include the overlay line at 100_000,
                        // producing labels wide enough to expand the gutter past VALUE_AXIS_GAP.
                        let mut chart = CandlestickChart::new(vec![
                            ("A", 50_000., 85_000., 45_000., 80_000.),
                            ("B", 60_000., 90_000., 55_000., 85_000.),
                        ])
                        .x(|d| d.0)
                        .open(|d| d.1)
                        .high(|d| d.2)
                        .low(|d| d.3)
                        .close(|d| d.4)
                        .bullish(gpui::rgb(0x247b51))
                        .line("MA", gpui::rgb(0x2563eb), |d| {
                            Some(if d.0 == "A" { 100_000. } else { 70_000. })
                        })
                        .y_axis(true)
                        .y_tick_count(4)
                        .y_tick_format(move |v| {
                            let label = format!("${v:.2}");
                            active_for_fmt.borrow().borrow_mut().push(label.clone());
                            label
                        });
                        chart.prepaint(bounds, window, cx);
                        let left = chart.axes.plot_left();
                        assert!(
                            left > crate::chart::VALUE_AXIS_GAP,
                            "wide outside y-axis labels expand the gutter past VALUE_AXIS_GAP (got {left})"
                        );
                        // Hover inside the y-axis gutter must not hit a candle.
                        assert!(
                            chart
                                .tooltip_state(point(px(left / 2.), px(40.)), bounds, cx)
                                .is_none()
                        );
                        // Hover inside the plot area hits a candle past the gutter.
                        let tip = chart
                            .tooltip_state(point(px(left + 40.), px(40.)), bounds, cx)
                            .expect("hover inside plot hits a candle");
                        assert!(tip.cross_line.x.as_f32() >= left);
                        hovered_center.set(tip.cross_line.x.as_f32());
                        gutter.set(left);
                        chart_left.set(bounds.left());
                        (chart, active)
                    },
                    move |bounds, (mut chart, active), window, cx| {
                        seen_paint.borrow_mut().clear();
                        *active.borrow_mut() = seen_paint;
                        chart.paint(bounds, window, cx);
                    },
                )
                .size(px(300.))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Harness {
            prepaint_labels: prepaint_labels.clone(),
            paint_labels: paint_labels.clone(),
            gutter: gutter.clone(),
            chart_left: chart_left.clone(),
            hovered_center: hovered_center.clone(),
        });
        cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            assert_eq!(prepaint_labels.borrow().len(), 4);
            assert_eq!(*prepaint_labels.borrow(), *paint_labels.borrow());
            let left = gutter.get();
            assert!(left > crate::chart::VALUE_AXIS_GAP);
            // Every painted candle quad starts past the y-axis gutter, and the
            // hovered candle center aligns with one of the painted candle quads.
            let bull = gpui::Background::from(gpui::rgb(0x247b51));
            let scale = window.scale_factor();
            let min_left = (chart_left.get() + px(left) - px(1.)).as_f32() * scale;
            let expected_center = (chart_left.get() + px(hovered_center.get())).as_f32() * scale;
            let candles: Vec<_> = window
                .painted_quads()
                .into_iter()
                .filter(|q| q.background == bull)
                .collect();
            assert!(!candles.is_empty());
            assert!(candles.iter().all(|q| q.bounds.left().0 >= min_left));
            assert!(candles.iter().any(|q| {
                let quad_center = (q.bounds.left().0 + q.bounds.right().0) / 2.;
                (quad_center - expected_center).abs() <= scale
            }));
        });
    }

    #[gpui::test]
    fn inside_y_axis_leaves_no_gutter_and_clamps_tick_count(cx: &mut TestAppContext) {
        let formatted = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));

        struct Harness {
            seen: Rc<std::cell::RefCell<Vec<String>>>,
            ran: Rc<Cell<bool>>,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen_paint = self.seen.clone();
                let seen_fmt = self.seen.clone();
                let ran = self.ran.clone();
                canvas(
                    move |bounds, window, cx| {
                        let ohlc_reads = Rc::new(Cell::new(0));
                        let r_x = ohlc_reads.clone();
                        let r_o = ohlc_reads.clone();
                        let r_h = ohlc_reads.clone();
                        let r_l = ohlc_reads.clone();
                        let r_c = ohlc_reads.clone();
                        let mut chart = CandlestickChart::new(vec![
                            ("A", 10., 30., 5., 20.),
                            ("B", 20., 35., 15., 25.),
                        ])
                        .x(move |d| {
                            r_x.set(r_x.get() + 1);
                            d.0
                        })
                        .open(move |d| {
                            r_o.set(r_o.get() + 1);
                            d.1
                        })
                        .high(move |d| {
                            r_h.set(r_h.get() + 1);
                            d.2
                        })
                        .low(move |d| {
                            r_l.set(r_l.get() + 1);
                            d.3
                        })
                        .close(move |d| {
                            r_c.set(r_c.get() + 1);
                            d.4
                        })
                        .y_axis(true)
                        .y_axis_label_placement(AxisLabelPlacement::Inside)
                        .y_tick_count(0) // clamped to 2
                        .y_tick_format(move |v| {
                            let label = format!("{v:.0}");
                            seen_fmt.borrow_mut().push(label.clone());
                            label
                        });
                        chart.prepaint(bounds, window, cx);
                        assert_eq!(chart.axes.plot_left(), 0.);
                        assert_eq!(
                            ohlc_reads.get(),
                            0,
                            "inside y-axis keeps prepaint lazy without traversing x or OHLC data"
                        );
                        chart
                    },
                    move |bounds, mut chart, window, cx| {
                        seen_paint.borrow_mut().clear();
                        chart.paint(bounds, window, cx);
                        assert_eq!(seen_paint.borrow().len(), 2);
                        assert_eq!(seen_paint.borrow().last().map(String::as_str), Some("5"));
                        ran.set(true);
                    },
                )
                .size(px(300.))
            }
        }

        cx.update(crate::init);
        let ran = Rc::new(Cell::new(false));
        let (_, cx) = cx.add_window_view(|_, _| Harness {
            seen: formatted,
            ran: ran.clone(),
        });
        cx.update(crate::test_redraw);
        assert!(ran.get());
    }

    #[gpui::test]
    fn pinned_y_domain_clips_candles_to_plot_area_without_bleeding_past_x_axis(
        cx: &mut TestAppContext,
    ) {
        let plot_bottom = Rc::new(Cell::new(px(0.)));
        let formatted = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));

        struct View {
            plot_bottom: Rc<Cell<Pixels>>,
            formatted: Rc<std::cell::RefCell<Vec<String>>>,
        }
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let plot_bottom = self.plot_bottom.clone();
                let formatted = self.formatted.clone();
                canvas(
                    move |bounds, window, cx| {
                        let fmt = formatted.clone();
                        let mut chart = chart(Rc::new(Cell::new(0)))
                            .bullish(gpui::rgb(0x247b51))
                            .y_domain(12., 22.)
                            .y_axis(true)
                            .y_tick_format(move |v| {
                                let label = format!("{v:.0}");
                                fmt.borrow_mut().push(label.clone());
                                label
                            });
                        plot_bottom.set(bounds.top() + px(chart.plot_height(bounds)));
                        chart.prepaint(bounds, window, cx);
                        chart
                    },
                    move |bounds, mut chart, window, cx| {
                        chart.paint(bounds, window, cx);
                    },
                )
                .size(px(300.))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| View {
            plot_bottom: plot_bottom.clone(),
            formatted: formatted.clone(),
        });
        cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            let bull = gpui::Background::from(gpui::rgb(0x247b51));
            let scale = window.scale_factor();
            let max_bottom = plot_bottom.get().as_f32() * scale + 0.5;
            let candles: Vec<_> = window
                .painted_quads()
                .into_iter()
                .filter(|q| q.background == bull)
                .collect();
            assert!(!candles.is_empty());
            assert!(
                candles
                    .iter()
                    .all(|q| q.content_mask.bounds.bottom().0 <= max_bottom),
                "pinned y_domain clips candle mask at the x-axis baseline"
            );
            assert!(
                !formatted.borrow().is_empty(),
                "y-axis labels still render when y_domain clips candles"
            );
        });

        // Candles completely outside a pinned domain produce no visible quads.
        struct OffscreenView;
        impl Render for OffscreenView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                chart(Rc::new(Cell::new(0)))
                    .bullish(gpui::rgb(0x247b51))
                    .y_domain(100., 200.)
                    .grid(false)
                    .x_axis(false)
                    .interactive(false)
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| OffscreenView);
        cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            let bull = gpui::Background::from(gpui::rgb(0x247b51));
            let visible_candles = window
                .painted_quads()
                .into_iter()
                .filter(|q| q.background == bull)
                .count();
            assert_eq!(visible_candles, 0);
        });
    }

    #[gpui::test]
    fn degenerate_y_domain_and_narrow_bounds_skip_labels_tooltip_and_grid(cx: &mut TestAppContext) {
        let formatted = Rc::new(Cell::new(0usize));
        let checked = Rc::new(Cell::new(false));

        struct DegenerateView {
            formatted: Rc<Cell<usize>>,
            checked: Rc<Cell<bool>>,
        }
        impl Render for DegenerateView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let formatted = self.formatted.clone();
                let checked = self.checked.clone();
                canvas(
                    move |bounds, window, cx| {
                        let fmt = formatted.clone();
                        let mut chart = chart(Rc::new(Cell::new(0)))
                            .bullish(gpui::rgb(0x247b51))
                            .y_domain(100., 100.)
                            .y_axis(true)
                            .y_tick_format(move |v| {
                                fmt.set(fmt.get() + 1);
                                format!("{v:.0}")
                            });
                        chart.prepaint(bounds, window, cx);
                        assert!(
                            chart
                                .tooltip_state(point(px(150.), px(40.)), bounds, cx)
                                .is_none(),
                            "degenerate y_domain does not show a tooltip on an empty plot"
                        );
                        checked.set(true);
                        chart
                    },
                    move |bounds, mut chart, window, cx| {
                        chart.paint(bounds, window, cx);
                    },
                )
                .size(px(300.))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| DegenerateView {
            formatted: formatted.clone(),
            checked: checked.clone(),
        });
        cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            assert!(checked.get());
            assert_eq!(formatted.get(), 0, "degenerate y_domain paints no y labels");
            let bull = gpui::Background::from(gpui::rgb(0x247b51));
            assert_eq!(
                window
                    .painted_quads()
                    .into_iter()
                    .filter(|q| q.background == bull)
                    .count(),
                0
            );
        });

        // Container narrower than the outside y-axis gutter must not draw gridlines into the gutter.
        struct NarrowView;
        impl Render for NarrowView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                canvas(
                    move |bounds, window, cx| {
                        let mut chart = chart(Rc::new(Cell::new(0))).y_axis(true);
                        chart.prepaint(bounds, window, cx);
                        chart
                    },
                    move |bounds, mut chart, window, cx| {
                        chart.paint(bounds, window, cx);
                    },
                )
                .w(px(20.))
                .h(px(200.))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| NarrowView);
        cx.update(|window, cx| {
            crate::test_redraw(window, cx);
            let grid_color = gpui::Background::from(cx.theme().chart_grid);
            let grid_quads = window
                .painted_quads()
                .into_iter()
                .filter(|q| q.background == grid_color)
                .count();
            assert_eq!(
                grid_quads, 0,
                "narrow container narrower than y-axis gutter paints no grid quads"
            );
        });
    }
}
