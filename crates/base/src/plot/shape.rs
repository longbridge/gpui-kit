use gpui::{Pixels, Point};

mod arc;
mod area;
mod bar;
mod line;
mod pie;
mod radial_line;
mod sankey;
mod stack;

pub use arc::{Arc, ArcData};
pub use area::Area;
pub use bar::{Bar, BarAlignment};
pub use line::Line;
pub use pie::Pie;
pub use radial_line::RadialLine;
pub use sankey::{
    Sankey, SankeyAlign, SankeyError, SankeyGraph, SankeyLink, SankeyLinkLayout, SankeyNodeLayout,
    SankeyValueScale, sankey_link_path,
};
pub use stack::{Stack, StackPoint, StackSeries};

/// The vertices of a step-after curve through `points`, d3's
/// `curveStepAfter`: each step holds the previous value to the next x, then
/// turns to the next value. The last point is included - its turn is the only
/// place the last value is drawn.
pub(crate) fn step_after_vertices(points: &[Point<Pixels>]) -> Vec<Point<Pixels>> {
    let Some((&first, rest)) = points.split_first() else {
        return Vec::new();
    };
    let mut vertices = Vec::with_capacity(points.len() * 2 - 1);
    vertices.push(first);
    let mut previous = first;
    for &point in rest {
        vertices.push(Point::new(point.x, previous.y));
        vertices.push(point);
        previous = point;
    }
    vertices
}

#[cfg(test)]
mod tests {
    use super::step_after_vertices;
    use gpui::{point, px};

    /// A step-after curve ends on its last point: the final turn is part of
    /// the curve, not skipped. Without it the last datum's value is never
    /// drawn, and a two-point curve is flat at the first value.
    #[test]
    fn step_after_vertices_reach_the_last_point() {
        assert!(step_after_vertices(&[]).is_empty());
        assert_eq!(
            step_after_vertices(&[point(px(0.), px(0.))]),
            vec![point(px(0.), px(0.))]
        );
        assert_eq!(
            step_after_vertices(&[point(px(0.), px(0.)), point(px(10.), px(5.))]),
            vec![
                point(px(0.), px(0.)),
                point(px(10.), px(0.)),
                point(px(10.), px(5.)),
            ]
        );
        assert_eq!(
            step_after_vertices(&[
                point(px(0.), px(0.)),
                point(px(10.), px(5.)),
                point(px(20.), px(1.)),
            ]),
            vec![
                point(px(0.), px(0.)),
                point(px(10.), px(0.)),
                point(px(10.), px(5.)),
                point(px(20.), px(5.)),
                point(px(20.), px(1.)),
            ]
        );
    }
}
