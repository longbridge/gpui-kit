// @reference: https://d3js.org/d3-shape/area

use gpui::{Background, Bounds, Path, PathBuilder, Pixels, Point, Window, px};

use crate::plot::{Curve, PathCache, ShapeKey, origin_point};

#[allow(clippy::type_complexity)]
pub struct Area<T> {
    data: Vec<T>,
    x: Box<dyn Fn(&T) -> Option<f32>>,
    y0: Option<f32>,
    y1: Box<dyn Fn(&T) -> Option<f32>>,
    fill: Background,
    stroke: Background,
    curve: Curve,
}

impl<T> Default for Area<T> {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            x: Box::new(|_| None),
            y0: None,
            y1: Box::new(|_| None),
            fill: Default::default(),
            stroke: Default::default(),
            curve: Curve::default(),
        }
    }
}

impl<T> Area<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the data of the Area.
    pub fn data<I>(mut self, data: I) -> Self
    where
        I: IntoIterator<Item = T>,
    {
        self.data = data.into_iter().collect();
        self
    }

    /// Set the x of the Area.
    pub fn x<F>(mut self, x: F) -> Self
    where
        F: Fn(&T) -> Option<f32> + 'static,
    {
        self.x = Box::new(x);
        self
    }

    /// Set the y0 of the Area.
    pub fn y0(mut self, y0: f32) -> Self {
        self.y0 = Some(y0);
        self
    }

    /// Set the y1 of the Area.
    pub fn y1<F>(mut self, y1: F) -> Self
    where
        F: Fn(&T) -> Option<f32> + 'static,
    {
        self.y1 = Box::new(y1);
        self
    }

    /// Set the fill color of the Area.
    pub fn fill(mut self, fill: impl Into<Background>) -> Self {
        self.fill = fill.into();
        self
    }

    /// Set the stroke color of the Area.
    pub fn stroke(mut self, stroke: impl Into<Background>) -> Self {
        self.stroke = stroke.into();
        self
    }

    /// Set how the Area's top line connects its points. Defaults to
    /// [`Curve::Natural`].
    pub fn curve(mut self, curve: Curve) -> Self {
        self.curve = curve;
        self
    }

    fn path(&self, bounds: &Bounds<Pixels>) -> (Option<Path>, Option<Path>) {
        let origin = bounds.origin;
        let mut area_builder = PathBuilder::fill();
        let mut line_builder = PathBuilder::stroke(px(1.));

        let (points, baseline_span) =
            project_area(&self.data, self.x.as_ref(), self.y1.as_ref(), origin);

        if points.is_empty() {
            return (None, None);
        }

        if points.len() == 1 {
            area_builder.move_to(points[0]);
            line_builder.move_to(points[0]);
            return (area_builder.build().ok(), line_builder.build().ok());
        }

        match self.curve {
            Curve::Natural => {
                area_builder.move_to(points[0]);
                line_builder.move_to(points[0]);
                let n = points.len();
                for i in 0..n - 1 {
                    let p0 = if i == 0 { points[0] } else { points[i - 1] };
                    let p1 = points[i];
                    let p2 = points[i + 1];
                    let p3 = if i + 2 < n {
                        points[i + 2]
                    } else {
                        points[n - 1]
                    };

                    // Catmull-Rom to Bezier
                    let c1 = Point::new(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
                    let c2 = Point::new(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);

                    area_builder.cubic_bezier_to(p2, c1, c2);
                    line_builder.cubic_bezier_to(p2, c1, c2);
                }
            }
            Curve::Linear => {
                area_builder.move_to(points[0]);
                line_builder.move_to(points[0]);
                for p in &points[1..] {
                    area_builder.line_to(*p);
                    line_builder.line_to(*p);
                }
            }
            Curve::StepAfter => {
                area_builder.move_to(points[0]);
                line_builder.move_to(points[0]);
                for (i, p) in points.windows(2).enumerate() {
                    area_builder.line_to(Point::new(p[1].x, p[0].y));
                    line_builder.line_to(Point::new(p[1].x, p[0].y));
                    // Don't draw the vertical line for the last point
                    if i < points.len() - 2 {
                        area_builder.line_to(p[1]);
                        line_builder.line_to(p[1]);
                    }
                }
            }
        }

        // Close path
        if let (Some((first, last)), Some(y)) = (baseline_span, self.y0) {
            let baseline = origin_point(px(0.), px(y), origin);
            area_builder.line_to(Point::new(last, baseline.y));
            area_builder.line_to(Point::new(first, baseline.y));
            area_builder.close();
        }

        (area_builder.build().ok(), line_builder.build().ok())
    }

    /// Paint the Area, reusing the fill and stroke tessellated by an earlier
    /// paint while the projected points, baseline and curve style are
    /// unchanged. `fill` and `line` are the two caches this area keeps
    /// together; see [`Line::paint_cached`](super::Line::paint_cached).
    pub fn paint_cached(
        &self,
        bounds: &Bounds<Pixels>,
        fill: &mut PathCache,
        line: &mut PathCache,
        window: &mut Window,
    ) {
        let mut key = ShapeKey::new((self.curve, self.y0.map(f32::to_bits)));
        for v in self.data.iter() {
            if let (Some(x), Some(y)) = ((self.x)(v), (self.y1)(v)) {
                key.f32(x).f32(y);
            }
        }
        let key = key.finish();
        // One miss builds both paths; the second cache takes the stroke from
        // the stash instead of building again.
        let mut stroke_path = None;
        let fill_path = fill.get(key, bounds.origin, || {
            let (area, stroke) = self.path(bounds);
            stroke_path = Some(stroke);
            area
        });
        let line_path = line.get(key, bounds.origin, || {
            stroke_path.take().unwrap_or_else(|| self.path(bounds).1)
        });
        if let Some(area) = fill_path {
            window.paint_path(area, self.fill);
        }
        if let Some(line) = line_path {
            window.paint_path(line, self.stroke);
        }
    }

    /// Paint the Area.
    pub fn paint(&self, bounds: &Bounds<Pixels>, window: &mut Window) {
        let (area, line) = self.path(bounds);

        if let Some(area) = area {
            window.paint_path(area, self.fill);
        }
        if let Some(line) = line {
            window.paint_path(line, self.stroke);
        }
    }
}

/// Project an area's data to points, and the x span its baseline closes
/// under: the first and last point actually drawn. A datum an accessor
/// rejects is skipped by the path, so it must not stretch the baseline.
fn project_area<T>(
    data: &[T],
    x: &dyn Fn(&T) -> Option<f32>,
    y: &dyn Fn(&T) -> Option<f32>,
    origin: Point<Pixels>,
) -> (Vec<Point<Pixels>>, Option<(Pixels, Pixels)>) {
    let mut points = Vec::new();
    for value in data {
        if let (Some(x), Some(y)) = (x(value), y(value)) {
            points.push(origin_point(px(x), px(y), origin));
        }
    }
    let span = points
        .first()
        .zip(points.last())
        .map(|(first, last)| (first.x, last.x));
    (points, span)
}

#[cfg(test)]
mod tests {
    use super::*;

    use gpui::point;

    #[test]
    fn baseline_span_follows_the_drawn_points() {
        // The first and last datum have no y: the path skips them, so the
        // baseline closes under the middle points instead of the raw data.
        let data = [(0., None), (10., Some(50.)), (20., Some(30.)), (30., None)];
        let (points, span) = project_area(
            &data,
            &|datum| Some(datum.0),
            &|datum| datum.1,
            point(px(0.), px(0.)),
        );

        assert_eq!(
            points,
            vec![point(px(10.), px(50.)), point(px(20.), px(30.))]
        );
        assert_eq!(span, Some((px(10.), px(20.))));

        // Nothing drawn: there is no baseline to close.
        let (points, span) =
            project_area(&data, &|_| None, &|datum| datum.1, point(px(0.), px(0.)));
        assert!(points.is_empty());
        assert_eq!(span, None);
    }
}
