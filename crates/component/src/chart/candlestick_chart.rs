use std::{cell::OnceCell, hash::Hash, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, ElementId, Hsla, IntoElement, Pixels, Point, SharedString, Window,
    fill, point, px,
};
use gpui_component_macros::IntoPlot;
use rust_i18n::t;

use crate::{
    ActiveTheme,
    plot::{
        Curve, Grid, PathCaches, Plot, PlotAppear, PlotAxis, origin_point,
        scale::{PlotValue, Scale, ScaleBand, ScaleLinear},
        shape::Line,
        tooltip::{CrossLine, Tooltip, TooltipState},
    },
};

use super::{
    AXIS_GAP, ChartAppear, MAX_BAND_WIDTH, TooltipContent, build_band_labels, caller_id,
    labeled_items, reveal_mask,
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
        Some(
            ScaleBand::new(
                self.data.iter().map(|v| x_fn(v)),
                [0., bounds.size.width.as_f32()],
            )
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

    fn y_scale(&self, prices: impl Iterator<Item = Y>, height: f32) -> ScaleLinear<Y> {
        if self.lines.is_empty() {
            return ScaleLinear::new(prices, [height, 10.]);
        }
        let lines = self
            .lines
            .iter()
            .flat_map(|line| line.values.iter().flatten().copied());
        ScaleLinear::new(prices.chain(lines), [height, 10.])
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
        _window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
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
        let prices = quote_bounds(
            self.data
                .iter()
                .map(|d| [high_fn(d), low_fn(d), open_fn(d), close_fn(d)]),
        );
        let y = self.y_scale(prices, height);

        // Draw X axis
        let mut axis = PlotAxis::new().stroke(cx.theme().border);
        if self.x_axis {
            let labels = build_band_labels(
                &self.data,
                x_fn.as_ref(),
                &x,
                band_width,
                &labeled_items(self.data.len(), None, self.tick_margin),
                cx.theme().muted_foreground,
            );
            axis = axis.x(height).x_label(labels);
        }
        axis.paint(&bounds, window, cx);

        // Draw grid
        if self.grid {
            Grid::new()
                .y((0..=3).map(|i| height * i as f32 / 4.0))
                .stroke(cx.theme().border)
                .dash_array(&[px(4.), px(2.)])
                .paint(&bounds, window);
        }

        // Draw candlesticks
        let (bullish, bearish) = self.candle_colors(cx);
        let origin = bounds.origin;
        let x_fn = x_fn.clone();
        let open_fn = open_fn.clone();
        let high_fn = high_fn.clone();
        let low_fn = low_fn.clone();
        let close_fn = close_fn.clone();

        // The candles draw in from the left under a mask.
        let reveal = reveal_mask(bounds, 0., self.appear.get().progress());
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
                let (top, bottom) = if is_bullish {
                    (close_y, open_y)
                } else {
                    (open_y, close_y)
                };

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

        // Ignore the x-axis label gutter so hovering the labels doesn't show a tooltip.
        if position.y.as_f32() > self.plot_height(bounds) {
            return None;
        }

        self.with_x_scale(bounds, |x| {
            let index = x.nearest_index(position.x.as_f32());
            let d = self.data.get(index)?;
            if !self.has_quote(d) {
                return None;
            }
            let center = x.tick(&x_fn(d))? + x.band_width() / 2.;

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
}
