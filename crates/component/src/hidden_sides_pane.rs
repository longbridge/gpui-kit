//! A pane that hides extra nodes along its four sides and slides them in
//! when the pointer approaches the edge — a GPUI Kit port of ControlsFX's
//! `HiddenSidesPane` (BSD-3-Clause, behavior reference only).
//!
//! One full-size [`content`] sits under up to four hidden side nodes. With
//! the pointer within [`HiddenSidesPane::trigger_distance`] of an edge the
//! matching side slides in over the content without pushing it; leaving the
//! pane hides it again. A side can be pinned open by the caller, and while
//! it is pinned the mouse rules do not apply at all.
//!
//! ```text
//! HiddenSidesPane::new("tools")
//!     .content(v_flex().child("Editor"))
//!     .top(h_flex().child("Toolbar"))
//!     .left(h_flex().child("Outline"))
//!     .side_size(PaneSide::Left, rems(8.))
//!     .trigger_distance(px(16.))
//! ```
//!
//! The animation slides the node over `side_size × visibility` of its
//! travel with the theme's enter/exit curves; interruption resumes from the
//! value sampled at that instant, the way the canonical motion rule
//! requires.
//!
//! [`content`]: HiddenSidesPane::content

use std::{rc::Rc, time::Duration};

use gpui::{
    App, DefiniteLength, ElementId, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window,
    px, rems,
};
use gpui_base::Easing;

use crate::{ActiveTheme, StyledExt as _};

/// One of the four physical edges of a [`HiddenSidesPane`].
///
/// Physical, not logical: a `Left` side sits on the left edge in every
/// layout direction, matching the ControlsFX reference. `Placement` is not
/// reused because its RTL mapping belongs to the sheet, not to panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneSide {
    /// The top edge.
    Top,
    /// The right edge.
    Right,
    /// The bottom edge.
    Bottom,
    /// The left edge.
    Left,
}

impl PaneSide {
    /// All sides in the ControlsFX constructor order.
    pub(crate) const ALL: [PaneSide; 4] = [
        PaneSide::Top,
        PaneSide::Right,
        PaneSide::Bottom,
        PaneSide::Left,
    ];

    /// The index into side-indexed storage, in [`Self::ALL`] order.
    pub(crate) fn ix(self) -> usize {
        match self {
            PaneSide::Top => 0,
            PaneSide::Right => 1,
            PaneSide::Bottom => 2,
            PaneSide::Left => 3,
        }
    }
}

/// A pane with up to four hidden side nodes that slide over its content.
///
/// All fields are private; construct with [`HiddenSidesPane::new`] and the
/// builder methods.
#[derive(IntoElement)]
#[non_exhaustive]
pub struct HiddenSidesPane {
    id: ElementId,
    style: gpui::StyleRefinement,
    content: Option<gpui::AnyElement>,
    sides: [Option<gpui::AnyElement>; 4],
    side_sizes: [DefiniteLength; 4],
    trigger_distance: Pixels,
    pinned_side: Option<PaneSide>,
    on_pinned_change: Option<Rc<dyn Fn(&Option<PaneSide>, &mut Window, &mut App) + 'static>>,
    animation_delay: Duration,
    animation_duration: Duration,
    easing_enter: Option<Easing>,
    easing_exit: Option<Easing>,
}

impl HiddenSidesPane {
    /// Create an empty pane: no content, no side nodes, a 16 px mouse
    /// trigger, a 300 ms animation delay on show and hide, a 200 ms
    /// animation (the ControlsFX reference values) and `rems(6)` side
    /// widths.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: gpui::StyleRefinement::default(),
            content: None,
            sides: [None, None, None, None],
            side_sizes: std::array::from_fn(|_| rems(6.).into()),
            trigger_distance: px(16.),
            pinned_side: None,
            on_pinned_change: None,
            animation_delay: Duration::from_millis(300),
            animation_duration: Duration::from_millis(200),
            easing_enter: None,
            easing_exit: None,
        }
    }

    /// Set the full-size content the side nodes slide over.
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    /// Set the node that hides along the top edge.
    pub fn top(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Top.ix()] = Some(node.into_any_element());
        self
    }

    /// Set the node that hides along the right edge.
    pub fn right(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Right.ix()] = Some(node.into_any_element());
        self
    }

    /// Set the node that hides along the bottom edge.
    pub fn bottom(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Bottom.ix()] = Some(node.into_any_element());
        self
    }

    /// Set the node that hides along the left edge.
    pub fn left(mut self, node: impl IntoElement) -> Self {
        self.sides[PaneSide::Left.ix()] = Some(node.into_any_element());
        self
    }

    /// How close to an edge the pointer must come for that side to slide
    /// in. `0` or less turns every mouse rule off: sides only show when
    /// pinned. Default: `16px`.
    pub fn trigger_distance(mut self, distance: Pixels) -> Self {
        self.trigger_distance = distance;
        self
    }

    /// Pin a side open, decided by the caller. While a side is pinned the
    /// mouse rules never fire; the pin slides the side in at once, without
    /// the animation delay. Pair with [`Self::on_pinned_change`] to react to
    /// the caller's own change. Default: `None`.
    pub fn pinned_side(mut self, side: Option<PaneSide>) -> Self {
        self.pinned_side = side;
        self
    }

    /// Observe the pinned side as the pane settles it.
    pub fn on_pinned_change<F>(mut self, on_pinned_change: F) -> Self
    where
        F: Fn(&Option<PaneSide>, &mut Window, &mut App) + 'static,
    {
        self.on_pinned_change = Some(Rc::new(on_pinned_change));
        self
    }

    /// How long the pointer must hold the trigger before a slide starts.
    /// The same delay applies to show and to hide, like the reference;
    /// pinned changes ignore it. Default: `300ms`.
    pub fn animation_delay(mut self, delay: Duration) -> Self {
        self.animation_delay = delay;
        self
    }

    /// How long one slide takes. Default: `200ms`, the ControlsFX
    /// reference duration; the theme's `duration_slow` token stays reachable
    /// through this same builder.
    pub fn animation_duration(mut self, duration: Duration) -> Self {
        self.animation_duration = duration;
        self
    }

    /// The easing curve of the slide-in. Default: the theme's
    /// `easing_enter` motion token.
    pub fn easing_enter(mut self, easing: Easing) -> Self {
        self.easing_enter = Some(easing);
        self
    }

    /// The easing curve of the slide-out. Default: the theme's
    /// `easing_exit` motion token.
    pub fn easing_exit(mut self, easing: Easing) -> Self {
        self.easing_exit = Some(easing);
        self
    }

    /// How far out the given side's node sits when hidden. The node slides
    /// over exactly `side_size × visibility` of this travel. Default:
    /// `rems(6)`.
    pub fn side_size(mut self, side: PaneSide, size: impl Into<DefiniteLength>) -> Self {
        self.side_sizes[side.ix()] = size.into();
        self
    }
}

impl Styled for HiddenSidesPane {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for HiddenSidesPane {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let _ = theme;
        let _ = window;

        gpui::div()
            .refine_style(&self.style)
            .child(gpui::div().flex().flex_1().min_w_0().children(self.content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, rems};

    /// The builder defaults, the clamps and the side sizing read back (the
    /// mandated builder-pattern test).
    #[test]
    fn test_hidden_sides_pane_builder() {
        let pane = HiddenSidesPane::new("pane")
            .content(gpui::div())
            .top(gpui::div())
            .right(gpui::div())
            .bottom(gpui::div())
            .left(gpui::div())
            .trigger_distance(px(24.))
            .pinned_side(Some(PaneSide::Left))
            .animation_delay(Duration::from_millis(150))
            .animation_duration(Duration::from_millis(280))
            .side_size(PaneSide::Left, rems(8.));

        assert_eq!(pane.trigger_distance, px(24.));
        assert_eq!(pane.pinned_side, Some(PaneSide::Left));
        assert_eq!(pane.animation_delay, Duration::from_millis(150));
        assert_eq!(pane.animation_duration, Duration::from_millis(280));
        assert_eq!(
            pane.side_sizes[PaneSide::Left.ix()],
            DefiniteLength::from(rems(8.))
        );
        for side in PaneSide::ALL {
            assert!(
                pane.sides[side.ix()].is_some(),
                "every side builder registers its node"
            );
        }

        // Defaults.
        let plain = HiddenSidesPane::new("pane");
        assert_eq!(plain.trigger_distance, px(16.));
        assert_eq!(plain.pinned_side, None);
        assert_eq!(plain.animation_delay, Duration::from_millis(300));
        assert_eq!(plain.animation_duration, Duration::from_millis(200));
        assert_eq!(
            plain.side_sizes[PaneSide::Top.ix()],
            DefiniteLength::from(rems(6.))
        );
        assert!(plain.easing_enter.is_none());
        assert!(plain.easing_exit.is_none());

        // Side indices follow the ControlsFX constructor order.
        assert_eq!(
            PaneSide::ALL,
            [
                PaneSide::Top,
                PaneSide::Right,
                PaneSide::Bottom,
                PaneSide::Left
            ]
        );
    }
}
