use std::{f32::consts::TAU, hash::Hash, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, ElementId, Hsla, IntoElement, Pixels, Point, SharedString, Window,
    point, px,
};
use gpui_component_macros::IntoPlot;

use super::{ChartAppear, caller_id};
use crate::{
    ActiveTheme,
    plot::{
        PathCaches, Plot, PlotAppear,
        scale::{PlotValue, Scale, ScaleBand},
        shape::{Arc, ArcData},
        tooltip::{PlotHover, Tooltip, TooltipState},
    },
};

/// The default inner radius, as a share of the outer one: a hole wide enough
/// that the innermost bar still reads as a bar.
const DEFAULT_INNER_RATIO: f32 = 0.3;

/// The gap between two bars, as a share of the distance between their starts.
const BAR_GAP: f32 = 0.2;

/// Opacity of the track, relative to its bar's color.
const TRACK_OPACITY: f32 = 0.2;

/// How much the bars other than the hovered one fade, as a share of their opacity.
const HOVER_DIM: f32 = 0.45;

/// The hover a radial bar chart paints, sampled once per frame in [`Plot::hover`].
#[derive(Clone, Copy)]
struct RadialBarHover {
    /// The index the hover has glided to, between two bars while it moves.
    index: f32,
    /// How far the hover has faded in.
    focus: f32,
}

/// A radial bar chart.
///
/// Each datum is one bar, bent around a shared center: the first datum is the
/// innermost ring, and a bar's length is its value's share of
/// [`RadialBarChart::max_value`].
#[derive(IntoPlot)]
pub struct RadialBarChart<T, Y>
where
    T: 'static,
    Y: PlotValue,
{
    data: Vec<T>,
    value: Option<Rc<dyn Fn(&T) -> Y>>,
    max_value: Option<Y>,
    color: Option<Rc<dyn Fn(&T) -> Hsla>>,
    inner_radius: Option<f32>,
    outer_radius: Option<f32>,
    start_angle: f32,
    end_angle: f32,
    track: bool,
    tooltip_name: Option<Rc<dyn Fn(&T) -> SharedString>>,
    tooltip_value: Option<Rc<dyn Fn(&T, f64) -> SharedString>>,
    id: ElementId,
    accessibility_label: Option<SharedString>,
    interactive: bool,
    appear: ChartAppear,
    hover: Option<RadialBarHover>,
}

impl<T, Y> RadialBarChart<T, Y>
where
    Y: PlotValue,
{
    #[track_caller]
    pub fn new<I>(data: I) -> Self
    where
        I: IntoIterator<Item = T>,
    {
        Self {
            data: data.into_iter().collect(),
            value: None,
            max_value: None,
            color: None,
            inner_radius: None,
            outer_radius: None,
            start_angle: 0.,
            end_angle: TAU,
            track: true,
            tooltip_name: None,
            tooltip_value: None,
            id: caller_id(),
            accessibility_label: None,
            interactive: true,
            appear: ChartAppear::default(),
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
    /// The layer is the hitbox under the cursor and what it drives: the other
    /// bars fade behind the hovered one, and a tooltip shows its value. Turn it
    /// off for a chart that only decorates, or one an element above it wants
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

    /// Set the value each bar's length stands for.
    ///
    /// Zero, a negative value, and one that is not finite draw no bar, only
    /// its track.
    pub fn value(mut self, value: impl Fn(&T) -> Y + 'static) -> Self {
        self.value = Some(Rc::new(value));
        self
    }

    /// Set the value a bar reaches the end angle at; a larger one stops there.
    ///
    /// Defaults to the largest value in the data.
    pub fn max_value(mut self, max_value: Y) -> Self {
        self.max_value = Some(max_value);
        self
    }

    /// Set the color of each bar (defaults to `cx.theme().chart_2`).
    ///
    /// The track takes the same color, fainter.
    pub fn color<H>(mut self, color: impl Fn(&T) -> H + 'static) -> Self
    where
        H: Into<Hsla> + 'static,
    {
        self.color = Some(Rc::new(move |d| color(d).into()));
        self
    }

    /// Set the radius the innermost bar starts at, in pixels.
    ///
    /// Defaults to 30% of the outer radius.
    pub fn inner_radius(mut self, inner_radius: f32) -> Self {
        self.inner_radius = Some(inner_radius);
        self
    }

    /// Set the radius the outermost bar ends at, in pixels.
    ///
    /// Defaults to 40% of the bounds height.
    pub fn outer_radius(mut self, outer_radius: f32) -> Self {
        self.outer_radius = Some(outer_radius);
        self
    }

    /// Set the angle every bar starts at, in radians clockwise from 12 o'clock.
    ///
    /// Defaults to `0.`.
    pub fn start_angle(mut self, start_angle: f32) -> Self {
        self.start_angle = start_angle;
        self
    }

    /// Set the angle a full bar ends at, in radians clockwise from 12 o'clock.
    ///
    /// Defaults to a full turn. Bars run clockwise for at most one turn, so a
    /// half gauge over the top goes from `-FRAC_PI_2` to `FRAC_PI_2`.
    pub fn end_angle(mut self, end_angle: f32) -> Self {
        self.end_angle = end_angle;
        self
    }

    /// Show or hide the track behind each bar, which marks its full length.
    ///
    /// Default is true.
    pub fn track(mut self, track: bool) -> Self {
        self.track = track;
        self
    }

    /// Name the bar under the cursor in the hover tooltip's row, beside its
    /// value. Unset, the row carries no name at all.
    pub fn tooltip_name(mut self, name: impl Fn(&T) -> SharedString + 'static) -> Self {
        self.tooltip_name = Some(Rc::new(name));
        self
    }

    /// Set the text of the hover tooltip's row; the raw number by default.
    ///
    /// The closure receives the datum and the value `value` returned for it.
    pub fn tooltip_value(mut self, value: impl Fn(&T, f64) -> SharedString + 'static) -> Self {
        self.tooltip_value = Some(Rc::new(value));
        self
    }

    /// The radii the bars are laid out between, as `(inner, outer)`.
    fn radii(&self, bounds: &Bounds<Pixels>) -> (f32, f32) {
        let outer = self
            .outer_radius
            .unwrap_or(bounds.size.height.as_f32() * 0.4)
            .max(0.);
        let inner = self
            .inner_radius
            .unwrap_or(outer * DEFAULT_INNER_RATIO)
            .max(0.)
            .min(outer);
        (inner, outer)
    }

    /// The band each datum's bar takes between the `(inner, outer)` radii, by
    /// index. Shared by `paint` and `tooltip_state` so the two stay in sync.
    fn band_scale(&self, (inner, outer): (f32, f32)) -> ScaleBand<usize> {
        // A gap has no second bar to clear when there is only one, which then
        // takes the radii it was given.
        let gap = if self.data.len() > 1 { BAR_GAP } else { 0. };
        ScaleBand::new(0..self.data.len(), [inner, outer]).padding_inner(gap)
    }

    /// The angle a full bar spans: up to one turn, and none when the angles
    /// run backwards or are not numbers.
    fn sweep(&self) -> f32 {
        let sweep = self.end_angle - self.start_angle;
        if sweep > 0. { sweep.min(TAU) } else { 0. }
    }

    /// The arc of bar `ix`, `sweep` long from the start angle.
    fn arc(&self, ix: usize, sweep: f32) -> ArcData<'static, ()> {
        ArcData::new(&(), ix, 0., self.start_angle, self.start_angle + sweep)
    }

    /// The value of datum `ix`, or `None` when it has no finite one.
    fn finite_value(&self, ix: usize) -> Option<f64> {
        let value_fn = self.value.as_ref()?;
        let value = value_fn(self.data.get(ix)?).to_f64()?;
        value.is_finite().then_some(value)
    }

    /// The value a full bar stands for: the set one, or the largest finite one.
    fn resolve_max_value(&self) -> f64 {
        match self.max_value {
            Some(max_value) => max_value.to_f64().unwrap_or(0.),
            None => (0..self.data.len())
                .filter_map(|ix| self.finite_value(ix))
                .fold(0., f64::max),
        }
    }

    /// The share of the sweep the bar of datum `ix` fills, `0..=1`.
    fn share(&self, ix: usize, max_value: f64) -> f32 {
        match self.finite_value(ix) {
            Some(value) if max_value.is_finite() && max_value > 0. => {
                (value / max_value).clamp(0., 1.) as f32
            }
            _ => 0.,
        }
    }

    /// The bar under the cursor at `position`, or `None` when it is off the
    /// bars or on one without a finite value.
    ///
    /// Hit-tests the whole length of the bars, not only the filled part, so a
    /// short bar is as easy to reach as a long one. The gap between two bars
    /// belongs to the nearer one.
    fn hovered_index(&self, position: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<usize> {
        let (inner, outer) = self.radii(&bounds);
        let position = point(position.x.as_f32(), position.y.as_f32());
        let ring = Arc::new().inner_radius(inner).outer_radius(outer);
        if !ring.contains(&self.arc(0, self.sweep()), position, &bounds) {
            return None;
        }

        let dx = position.x - bounds.size.width.as_f32() / 2.;
        let dy = position.y - bounds.size.height.as_f32() / 2.;
        let index = self.band_scale((inner, outer)).nearest_index(dx.hypot(dy));
        self.finite_value(index).map(|_| index)
    }

    /// The color of a bar: the per-datum one, or the theme's.
    fn bar_color(&self, datum: &T, cx: &App) -> Hsla {
        match self.color.as_ref() {
            Some(color_fn) => color_fn(datum),
            None => cx.theme().chart_2,
        }
    }

    /// The opacity of bar `ix` this frame: the hovered bar keeps its color and
    /// the others fade by their distance from where the hover has glided to.
    fn emphasis(&self, ix: usize) -> f32 {
        let Some(hover) = self.hover else {
            return 1.;
        };
        let distance = (ix as f32 - hover.index).abs().min(1.);
        1. - HOVER_DIM * hover.focus * distance
    }
}

impl<T, Y> Plot for RadialBarChart<T, Y>
where
    Y: PlotValue,
{
    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        if self.value.is_none() {
            return;
        }

        let scale = self.band_scale(self.radii(&bounds));
        let width = scale.band_width();
        let sweep = self.sweep();
        let max_value = self.resolve_max_value();
        // Every bar grows out of the start angle together as the chart appears.
        let appear = self.appear.get().progress();

        let caches = PathCaches::for_paint("bars", window, cx);
        for (ix, d) in self.data.iter().enumerate() {
            let Some(inner_radius) = scale.tick(&ix) else {
                continue;
            };
            let shape = Arc::new()
                .inner_radius(inner_radius)
                .outer_radius(inner_radius + width);
            let color = self.bar_color(d, cx);
            let track = self.arc(ix, sweep);
            let bar = self.arc(ix, sweep * self.share(ix, max_value) * appear);

            caches.update(cx, |caches, _| {
                let (track_cache, bar_cache) = caches.slot_pair(ix);
                if self.track {
                    let color = color.opacity(TRACK_OPACITY);
                    shape.paint_cached(&track, color, &bounds, track_cache, window);
                }
                let color = color.opacity(self.emphasis(ix));
                shape.paint_cached(&bar, color, &bounds, bar_cache, window);
            });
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
        let index = self.hovered_index(position, bounds)?;
        Some(TooltipState::new(index, position, vec![]))
    }

    fn hover(&mut self, hover: Option<&PlotHover>, window: &mut Window, cx: &mut App) {
        self.hover = hover.map(|hover| {
            // Glide over the index rather than a radius, which needs the bounds;
            // the focus hands over from bar to bar all the same.
            let target = px(hover.state().index as f32);
            let index = hover.glide(("radial-bar-chart", "bar"), target, window, cx);
            RadialBarHover {
                index: index.as_f32(),
                focus: hover.progress(),
            }
        });
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let d = self.data.get(state.index)?;
        let value = self.finite_value(state.index)?;
        let name = match self.tooltip_name.as_ref() {
            Some(tooltip_name) => tooltip_name(d),
            None => SharedString::default(),
        };
        let value_text = match self.tooltip_value.as_ref() {
            Some(tooltip_value) => tooltip_value(d, value),
            None => format!("{value}").into(),
        };

        Some(
            // Follow the cursor; the bar that keeps its color marks the datum.
            Tooltip::new(cursor, bounds.size)
                .gap(px(8.))
                .row(self.bar_color(d, cx), name, value_text)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_PI_2, PI};

    use gpui::{TestAppContext, size};

    use super::*;

    /// A 200x200 plot, centered on (100, 100).
    fn bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(200.), px(200.)))
    }

    fn chart(data: impl IntoIterator<Item = f64>) -> RadialBarChart<f64, f64> {
        RadialBarChart::new(data).value(|d| *d)
    }

    #[test]
    fn test_radial_bar_chart_builder() {
        let chart = chart([40., 80.])
            .max_value(100.)
            .color(|_| gpui::red())
            .inner_radius(30.)
            .outer_radius(90.)
            .start_angle(-FRAC_PI_2)
            .end_angle(FRAC_PI_2)
            .track(false)
            .tooltip_name(|_| "Chrome".into())
            .tooltip_value(|_, value| format!("{value:.0}%").into())
            .accessibility_label("Browser share")
            .interactive(false)
            .id("radial");

        assert_eq!(chart.data, [40., 80.]);
        assert_eq!(chart.max_value, Some(100.));
        assert_eq!(chart.radii(&bounds()), (30., 90.));
        assert_eq!(chart.sweep(), PI);
        assert!(!chart.track);
        assert_eq!((chart.color.as_ref().unwrap())(&40.), gpui::red());
        assert_eq!((chart.tooltip_name.as_ref().unwrap())(&40.), "Chrome");
        assert_eq!((chart.tooltip_value.as_ref().unwrap())(&40., 40.), "40%");
        assert_eq!(chart.accessibility_label, Some("Browser share".into()));
        assert!(!chart.interactive);
        assert_eq!(chart.id, ElementId::Name("radial".into()));
    }

    /// The bars and the gaps between them fill the radii exactly, first datum
    /// innermost, and a single bar has no gap to leave.
    #[test]
    fn bars_fill_the_radii_from_the_inside_out() {
        let chart = chart([1., 2., 3.]).inner_radius(20.).outer_radius(90.);
        let scale = chart.band_scale(chart.radii(&bounds()));
        // Three bars and two gaps, each gap a fifth of a 25px step.
        assert_eq!(scale.band_width().round(), 20.);
        assert_eq!(
            [0, 1, 2].map(|ix| scale.tick(&ix).unwrap().round()),
            [20., 45., 70.]
        );

        let single = self::chart([1.]).inner_radius(70.).outer_radius(90.);
        let scale = single.band_scale(single.radii(&bounds()));
        assert_eq!((scale.tick(&0), scale.band_width()), (Some(70.), 20.));
    }

    #[test]
    fn radii_default_to_the_height_and_never_cross() {
        let hole = |outer: f32| outer * DEFAULT_INNER_RATIO;
        assert_eq!(chart([1.]).radii(&bounds()), (hole(80.), 80.));
        assert_eq!(
            chart([1.]).outer_radius(50.).radii(&bounds()),
            (hole(50.), 50.)
        );
        assert_eq!(chart([1.]).inner_radius(95.).radii(&bounds()), (80., 80.));
        assert_eq!(chart([1.]).inner_radius(-5.).radii(&bounds()), (0., 80.));
        assert_eq!(
            chart([1.])
                .inner_radius(f32::NAN)
                .outer_radius(f32::NAN)
                .radii(&bounds()),
            (0., 0.)
        );
    }

    #[test]
    fn a_sweep_is_at_most_one_turn_clockwise() {
        let sweep = |start: f32, end: f32| chart([]).start_angle(start).end_angle(end).sweep();
        assert_eq!(chart([]).sweep(), TAU);
        assert_eq!(sweep(-FRAC_PI_2, FRAC_PI_2), PI);
        assert_eq!(sweep(0., TAU * 2.), TAU);
        assert_eq!(sweep(PI, 0.), 0.);
        assert_eq!(sweep(f32::NAN, PI), 0.);
    }

    /// A value past the maximum stops at the end angle, and one with no length
    /// to draw (zero, negative, not finite) fills nothing.
    #[test]
    fn a_bar_fills_its_share_of_the_maximum() {
        let shares = |chart: RadialBarChart<f64, f64>| {
            let max_value = chart.resolve_max_value();
            (0..chart.data.len())
                .map(|ix| chart.share(ix, max_value))
                .collect::<Vec<_>>()
        };

        assert_eq!(
            shares(chart([50., 200., 0., -50., f64::NAN, f64::INFINITY]).max_value(100.)),
            [0.5, 1., 0., 0., 0., 0.]
        );
        // The largest finite value is the default maximum.
        assert_eq!(
            shares(chart([10., f64::INFINITY, 40., f64::NAN])),
            [0.25, 0., 1., 0.]
        );
        // A maximum nothing can be a share of leaves every bar empty rather
        // than dividing by it.
        assert_eq!(shares(chart([0., -1.])), [0., 0.]);
        for max_value in [0., -10., f64::NAN, f64::INFINITY] {
            assert_eq!(shares(chart([1.]).max_value(max_value)), [0.]);
        }
        assert!(shares(chart([])).is_empty());
    }

    #[test]
    fn the_cursor_finds_a_bar_along_its_whole_track() {
        // Bars at 20..46.7 and 53.3..80 from the center, the gap split at 50.
        let hovered = |chart: &RadialBarChart<f64, f64>, x: f32, y: f32| {
            chart.hovered_index(point(px(x), px(y)), bounds())
        };
        let full = chart([1., 100.]).inner_radius(20.).outer_radius(80.);
        assert_eq!(hovered(&full, 100., 70.), Some(0));
        assert_eq!(hovered(&full, 100., 30.), Some(1));
        // The first bar fills 1% of its track; the rest of the track is still it.
        assert_eq!(hovered(&full, 70., 100.), Some(0));
        // Either side of the middle of the gap.
        assert_eq!(hovered(&full, 100., 51.), Some(0));
        assert_eq!(hovered(&full, 100., 49.), Some(1));
        // The hole and past the rim.
        assert_eq!(hovered(&full, 100., 95.), None);
        assert_eq!(hovered(&full, 100., 10.), None);

        // A half gauge over the top has nothing below its center.
        let gauge = chart([1., 100.])
            .inner_radius(20.)
            .outer_radius(80.)
            .start_angle(-FRAC_PI_2)
            .end_angle(FRAC_PI_2);
        assert_eq!(hovered(&gauge, 100., 30.), Some(1));
        assert_eq!(hovered(&gauge, 100., 170.), None);

        // A value that is not finite has nothing to report, and its neighbor
        // keeps its own index. Nor has a chart with no data.
        let gap = chart([f64::NAN, 100.]).inner_radius(20.).outer_radius(80.);
        assert_eq!(hovered(&gap, 100., 70.), None);
        assert_eq!(hovered(&gap, 100., 30.), Some(1));
        assert_eq!(hovered(&chart([]), 100., 50.), None);
    }

    #[test]
    fn bars_fade_by_their_distance_from_the_hovered_one() {
        let mut chart = chart([1., 2., 3.]);
        assert_eq!(chart.emphasis(0), 1.);

        chart.hover = Some(RadialBarHover {
            index: 1.,
            focus: 1.,
        });
        assert_eq!(chart.emphasis(1), 1.);
        assert_eq!(chart.emphasis(0), 1. - HOVER_DIM);
        assert_eq!(chart.emphasis(2), 1. - HOVER_DIM);
    }

    /// Values and shapes with nothing to draw are skipped, not tessellated.
    #[gpui::test]
    fn degenerate_charts_paint_without_panicking(cx: &mut TestAppContext) {
        use gpui::{Context, ParentElement as _, Render, Styled as _, div};

        struct View;
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let values = [1., 0., -2., f64::NAN, f64::INFINITY, 3.];
                div().w(px(100.)).h(px(100.)).children([
                    chart(values).id("values"),
                    chart(values).id("no-sweep").end_angle(-1.),
                    chart(values).id("no-width").inner_radius(400.),
                    chart([]).id("empty"),
                    RadialBarChart::new([1.]).id("no-value"),
                ])
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| View);
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
