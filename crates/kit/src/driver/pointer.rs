//! Pointer bookkeeping shared by every window: click counting and drag paths.
use crate::{Modifiers, MouseButton, Pixels, Point, point};
use std::time::{Duration, Instant};

const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(500);
const MULTI_CLICK_DISTANCE: f32 = 4.;

/// Counts consecutive presses of one button close together in time and space,
/// as the platform does for double and triple clicks.
#[derive(Default)]
pub(crate) struct ClickCounter {
    last: Option<Press>,
}

#[derive(Clone, Copy)]
struct Press {
    button: MouseButton,
    position: Point<Pixels>,
    at: Instant,
    count: usize,
}

impl ClickCounter {
    /// Records a press and returns its click count.
    pub(crate) fn press(
        &mut self,
        button: MouseButton,
        position: Point<Pixels>,
        at: Instant,
    ) -> usize {
        let count = match self.last {
            Some(last)
                if last.button == button
                    && at.saturating_duration_since(last.at) <= MULTI_CLICK_INTERVAL
                    && distance(last.position, position) <= MULTI_CLICK_DISTANCE =>
            {
                last.count + 1
            }
            _ => 1,
        };
        self.last = Some(Press {
            button,
            position,
            at,
            count,
        });
        count
    }

    /// The count of the latest press of `button`, for its release.
    pub(crate) fn count(&self, button: MouseButton) -> usize {
        self.last
            .filter(|last| last.button == button)
            .map_or(1, |last| last.count)
    }
}

fn distance(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let dx = f32::from(a.x - b.x);
    let dy = f32::from(a.y - b.y);
    (dx * dx + dy * dy).sqrt()
}

/// Intermediate pointer positions after `from`, ending exactly at `to`.
pub(crate) fn drag_path(
    from: Point<Pixels>,
    to: Point<Pixels>,
    steps: usize,
) -> Vec<Point<Pixels>> {
    (1..=steps)
        .map(|step| {
            if step == steps {
                return to;
            }
            let fraction = step as f32 / steps as f32;
            point(
                from.x + (to.x - from.x) * fraction,
                from.y + (to.y - from.y) * fraction,
            )
        })
        .collect()
}

/// The modifiers-changed event needed to move from `current` to `wanted`.
pub(crate) fn modifier_change(current: Modifiers, wanted: Modifiers) -> Option<Modifiers> {
    (current != wanted).then_some(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::px;

    #[test]
    fn counts_presses_within_interval_and_distance() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let origin = point(px(10.), px(10.));
        let mut counter = ClickCounter::default();
        assert_eq!(counter.press(MouseButton::Left, origin, at(0)), 1);
        assert_eq!(counter.press(MouseButton::Left, origin, at(300)), 2);
        assert_eq!(
            counter.press(MouseButton::Left, point(px(13.), px(12.)), at(800)),
            3
        );
        assert_eq!(counter.count(MouseButton::Left), 3);
        assert_eq!(counter.count(MouseButton::Right), 1);
        // Too late.
        assert_eq!(counter.press(MouseButton::Left, origin, at(1301)), 1);
        // Too far: 5px.
        assert_eq!(
            counter.press(MouseButton::Left, point(px(13.), px(14.)), at(1400)),
            1
        );
        // Another button.
        assert_eq!(
            counter.press(MouseButton::Right, point(px(13.), px(14.)), at(1500)),
            1
        );
        assert_eq!(
            counter.press(MouseButton::Left, point(px(13.), px(14.)), at(1600)),
            1
        );
    }

    #[test]
    fn drag_path_interpolates_to_the_end() {
        let path = drag_path(point(px(0.), px(0.)), point(px(10.), px(-20.)), 4);
        assert_eq!(
            path,
            vec![
                point(px(2.5), px(-5.)),
                point(px(5.), px(-10.)),
                point(px(7.5), px(-15.)),
                point(px(10.), px(-20.)),
            ]
        );
        assert_eq!(
            drag_path(point(px(1.), px(1.)), point(px(3.), px(3.)), 1),
            vec![point(px(3.), px(3.))]
        );
    }

    #[test]
    fn modifier_changes_only_when_different() {
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(modifier_change(Modifiers::default(), shift), Some(shift));
        assert_eq!(modifier_change(shift, shift), None);
        assert_eq!(
            modifier_change(shift, Modifiers::default()),
            Some(Modifiers::default())
        );
    }
}
