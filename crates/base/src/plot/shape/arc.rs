// @reference: https://d3js.org/d3-shape/arc

use std::{
    f32::consts::{PI, TAU},
    fmt::Debug,
};

use gpui::{Background, Bounds, Path, PathBuilder, Pixels, Point, Window, point, px};

use crate::plot::{PathCache, ShapeKey};

const EPSILON: f32 = 1e-12;

/// The pad angle a full circle is drawn with, whatever its own: a sliver, so
/// the path does not start and end on the same point.
const FULL_CIRCLE_PAD_ANGLE: f32 = 0.0001;

/// The pad angle to draw a slice spanning `span` radians with: its own, or
/// [`FULL_CIRCLE_PAD_ANGLE`] when the slice is the whole circle.
fn slice_pad_angle(span: f32, pad_angle: f32) -> f32 {
    if span >= TAU - FULL_CIRCLE_PAD_ANGLE {
        FULL_CIRCLE_PAD_ANGLE
    } else {
        pad_angle
    }
}

const HALF_PI: f32 = PI / 2.;

/// One slice of a [`Pie`](super::Pie): its datum and the angles it spans, in
/// radians with 0 at 12 o'clock and positive angles proceeding clockwise.
#[non_exhaustive]
pub struct ArcData<'a, T> {
    pub data: &'a T,
    pub index: usize,
    pub value: f32,
    pub start_angle: f32,
    pub end_angle: f32,
    pub pad_angle: f32,
}

impl<'a, T> ArcData<'a, T> {
    /// A slice of `data` from `start_angle` to `end_angle`, with no padding.
    /// Set the remaining fields directly when they matter, e.g. `pad_angle`.
    pub fn new(data: &'a T, index: usize, value: f32, start_angle: f32, end_angle: f32) -> Self {
        Self {
            data,
            index,
            value,
            start_angle,
            end_angle,
            pad_angle: 0.,
        }
    }
}

impl<T> Debug for ArcData<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ArcData {{ index: {}, value: {}, start_angle: {}, end_angle: {}, pad_angle: {} }}",
            self.index, self.value, self.start_angle, self.end_angle, self.pad_angle
        )
    }
}

pub struct Arc {
    inner_radius: f32,
    outer_radius: f32,
}

impl Default for Arc {
    fn default() -> Self {
        Self {
            inner_radius: 0.,
            outer_radius: 0.,
        }
    }
}

impl Arc {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the inner radius of the Arc.
    pub fn inner_radius(mut self, inner_radius: f32) -> Self {
        self.inner_radius = inner_radius;
        self
    }

    /// Set the outer radius of the Arc.
    pub fn outer_radius(mut self, outer_radius: f32) -> Self {
        self.outer_radius = outer_radius;
        self
    }

    /// Get the centroid of the Arc.
    pub fn centroid<T>(&self, arc: &ArcData<T>) -> Point<f32> {
        let start_angle = arc.start_angle - HALF_PI;
        let end_angle = arc.end_angle - HALF_PI;
        let r = (self.inner_radius + self.outer_radius) / 2.;
        let a = (start_angle + end_angle) / 2.;

        point(r * a.cos(), r * a.sin())
    }

    fn path<T>(&self, arc: &ArcData<T>, bounds: &Bounds<Pixels>) -> Option<Path> {
        let start_angle = arc.start_angle - HALF_PI;
        let end_angle = arc.end_angle - HALF_PI;
        let da = end_angle - start_angle;
        let pad_angle = slice_pad_angle(da, arc.pad_angle);
        let r0 = self.inner_radius.max(0.);
        let r1 = self.outer_radius.max(0.);

        // Calculate the center point.
        let center_x = bounds.origin.x.as_f32() + bounds.size.width.as_f32() / 2.;
        let center_y = bounds.origin.y.as_f32() + bounds.size.height.as_f32() / 2.;

        // Angle difference.
        if r1 < EPSILON || da.abs() < EPSILON {
            return None;
        }

        // Handle pad angle.
        let (a0_outer, a1_outer, a0_inner, a1_inner) = if r0 > EPSILON && pad_angle > 0.0 {
            let pad_width = r1 * pad_angle;
            let pad_angle_outer = pad_width / r1;
            let mut pad_angle_inner = pad_width / r0;
            let max_inner_pad = da * 0.8;
            if pad_angle_inner > max_inner_pad {
                pad_angle_inner = max_inner_pad;
            }
            (
                start_angle + pad_angle_outer * 0.5,
                end_angle - pad_angle_outer * 0.5,
                start_angle + pad_angle_inner * 0.5,
                end_angle - pad_angle_inner * 0.5,
            )
        } else {
            let pad = pad_angle * 0.5;
            (
                start_angle + pad,
                end_angle - pad,
                start_angle + pad,
                end_angle - pad,
            )
        };

        let da_outer = a1_outer - a0_outer;
        if da_outer <= 0. {
            return None;
        }

        // Calculate the start and end points of the outer arc.
        let x01 = center_x + r1 * a0_outer.cos();
        let y01 = center_y + r1 * a0_outer.sin();
        let x11 = center_x + r1 * a1_outer.cos();
        let y11 = center_y + r1 * a1_outer.sin();

        let mut builder = PathBuilder::fill();

        // Move to the start point of the outer arc.
        builder.move_to(point(px(x01), px(y01)));

        // Draw the outer arc.
        let large_arc = (a1_outer - a0_outer).abs() > PI;
        builder.arc_to(
            point(px(r1), px(r1)),
            px(0.),
            large_arc,
            true,
            point(px(x11), px(y11)),
        );

        if r0 > EPSILON {
            // End point of the inner arc.
            let x10 = center_x + r0 * a1_inner.cos();
            let y10 = center_y + r0 * a1_inner.sin();
            builder.line_to(point(px(x10), px(y10)));

            // Draw the inner arc.
            let x00 = center_x + r0 * a0_inner.cos();
            let y00 = center_y + r0 * a0_inner.sin();
            let large_arc_inner = (a1_inner - a0_inner).abs() > PI;
            builder.arc_to(
                point(px(r0), px(r0)),
                px(0.),
                large_arc_inner,
                false,
                point(px(x00), px(y00)),
            );
        } else {
            // If there is no inner radius, draw a line to the center.
            builder.line_to(point(px(center_x), px(center_y)));
        }

        builder.build().ok()
    }

    /// Whether the cursor at `position` (relative to the bounds origin) is on
    /// this arc's slice: within its angles and between this arc's radii.
    pub fn contains<T>(
        &self,
        arc: &ArcData<T>,
        position: Point<f32>,
        bounds: &Bounds<Pixels>,
    ) -> bool {
        let dx = position.x - bounds.size.width.as_f32() / 2.;
        let dy = position.y - bounds.size.height.as_f32() / 2.;
        let radius = dx.hypot(dy);
        let r0 = self.inner_radius.max(0.);
        let r1 = self.outer_radius.max(0.);
        if radius < r0 || radius > r1 {
            return false;
        }

        // Screen angle -> pie angle (0 at 12 o'clock, clockwise), in [0, TAU).
        let angle = (dy.atan2(dx) + HALF_PI).rem_euclid(2. * PI);
        // A pie can start anywhere, so the slice's angles may lie outside
        // [0, TAU): measure the cursor from the slice's start instead.
        let span = arc.end_angle - arc.start_angle;
        span >= 2. * PI || (angle - arc.start_angle).rem_euclid(2. * PI) < span
    }

    /// Paint the Arc, reusing the path tessellated by an earlier paint while its
    /// angles, radii and the bounds size are unchanged; see
    /// [`Line::paint_cached`](super::Line::paint_cached).
    ///
    /// To paint one slice at other radii (e.g. lifted on hover), build another
    /// `Arc` with those radii.
    pub fn paint_cached<T>(
        &self,
        arc: &ArcData<T>,
        fill: impl Into<Background>,
        bounds: &Bounds<Pixels>,
        cache: &mut PathCache,
        window: &mut Window,
    ) {
        let key = ShapeKey::new((
            bounds.size.width.as_f32().to_bits(),
            bounds.size.height.as_f32().to_bits(),
        ))
        .f32(arc.start_angle)
        .f32(arc.end_angle)
        .f32(arc.pad_angle)
        .f32(self.inner_radius)
        .f32(self.outer_radius)
        .finish();
        let path = cache.get(key, bounds.origin, || self.path(arc, bounds));
        if let Some(path) = path {
            window.paint_path(path, fill);
        }
    }

    /// Paint the Arc.
    pub fn paint<T>(
        &self,
        arc: &ArcData<T>,
        fill: impl Into<Background>,
        bounds: &Bounds<Pixels>,
        window: &mut Window,
    ) {
        if let Some(path) = self.path(arc, bounds) {
            window.paint_path(path, fill);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_arc_default() {
        let arc = Arc::default();
        assert_eq!(arc.inner_radius, 0.);
        assert_eq!(arc.outer_radius, 0.);
    }

    #[test]
    fn test_arc_builder() {
        let arc = Arc::new().inner_radius(10.).outer_radius(20.);

        assert_eq!(arc.inner_radius, 10.);
        assert_eq!(arc.outer_radius, 20.);
    }

    #[test]
    fn test_arc_centroid() {
        let arc = Arc::new().inner_radius(10.).outer_radius(20.);

        let arc_data = ArcData {
            data: &(),
            index: 0,
            value: 1.,
            start_angle: 0.,
            end_angle: PI,
            pad_angle: 0.,
        };

        let centroid = arc.centroid(&arc_data);
        let expected_radius = (10. + 20.) / 2.;
        let expected_angle = (0. + PI - 2. * HALF_PI) / 2.;

        assert_eq!(centroid.x, expected_radius * expected_angle.cos());
        assert_eq!(centroid.y, expected_radius * expected_angle.sin());
    }

    #[test]
    fn a_slice_keeps_its_pad_angle_unless_it_is_the_whole_circle() {
        use std::f32::consts::TAU;

        // Half the circle or more is still a slice with neighbours to clear.
        assert_eq!(slice_pad_angle(PI, 0.04), 0.04);
        assert_eq!(slice_pad_angle(PI * 1.5, 0.04), 0.04);
        assert_eq!(slice_pad_angle(PI * 0.5, 0.04), 0.04);
        // Only a full circle swaps its pad for a sliver, so its path does not
        // start and end on the same point.
        assert_eq!(slice_pad_angle(TAU, 0.04), FULL_CIRCLE_PAD_ANGLE);
        assert_eq!(slice_pad_angle(TAU, 0.), FULL_CIRCLE_PAD_ANGLE);
    }

    #[test]
    fn test_arc_contains() {
        use gpui::{point, px, size};

        // A 100x100 plot: center (50, 50). The right half, 12 to 6 o'clock.
        let arc = Arc::new().inner_radius(10.).outer_radius(40.);
        let right_half = ArcData {
            data: &(),
            index: 0,
            value: 1.,
            start_angle: 0.,
            end_angle: PI,
            pad_angle: 0.,
        };
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));

        // 3 o'clock, between the radii.
        assert!(arc.contains(&right_half, point(80., 50.), &bounds));
        // 9 o'clock is the other half.
        assert!(!arc.contains(&right_half, point(20., 50.), &bounds));
        // Inside the hole and past the rim.
        assert!(!arc.contains(&right_half, point(55., 50.), &bounds));
        assert!(!arc.contains(&right_half, point(95., 50.), &bounds));
        // A wider arc reaches the same point.
        let wider = Arc::new().inner_radius(10.).outer_radius(50.);
        assert!(wider.contains(&right_half, point(95., 50.), &bounds));
        // 12 o'clock is the start of this arc, 6 o'clock the start of the next.
        assert!(arc.contains(&right_half, point(50., 20.), &bounds));
        assert!(!arc.contains(&right_half, point(50., 80.), &bounds));
    }

    #[test]
    fn contains_follows_a_slice_whose_angles_leave_zero_to_tau() {
        use gpui::{point, px, size};

        // A pie started at 9 o'clock: its first slice, the top half, runs
        // from -PI/2 to PI/2.
        let arc = Arc::new().inner_radius(10.).outer_radius(40.);
        let top_half = ArcData {
            data: &(),
            index: 0,
            value: 1.,
            start_angle: -HALF_PI,
            end_angle: HALF_PI,
            pad_angle: 0.,
        };
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));

        // About 10:30 and 1:30: both halves of the slice.
        assert!(arc.contains(&top_half, point(30., 30.), &bounds));
        assert!(arc.contains(&top_half, point(70., 30.), &bounds));
        // The bottom half belongs to the next slice.
        assert!(!arc.contains(&top_half, point(30., 70.), &bounds));
        assert!(!arc.contains(&top_half, point(70., 70.), &bounds));

        // A slice that ends past a full turn wraps the same way.
        let wrapped = ArcData {
            end_angle: PI * 2.5,
            start_angle: PI * 1.5,
            ..top_half
        };
        assert!(arc.contains(&wrapped, point(30., 30.), &bounds));
        assert!(arc.contains(&wrapped, point(70., 30.), &bounds));
        assert!(!arc.contains(&wrapped, point(70., 70.), &bounds));
    }
}
