use super::{ProgressIndicatorContext, ProgressIndicatorVariant};
use crate::{ActiveTheme, Sizable, Size, StyledExt};
use gpui::{
    Animation, AnimationExt as _, App, Background, ElementId, Hsla, IntoElement, IsZero as _,
    ParentElement, RenderOnce, SharedString, StyleRefinement, Styled, Window, ease_in_out,
    prelude::FluentBuilder, px, relative,
};
use gpui_base::{
    LayoutDirection, LogicalStyledExt as _, Progress as BaseProgress, ProgressIndicator,
    ProgressTrack, Transition, transition,
};
use std::time::Duration;

/// A linear horizontal progress bar element.
#[derive(IntoElement)]
pub struct Progress {
    id: ElementId,
    style: StyleRefinement,
    color: Option<Hsla>,
    value: f32,
    accessibility_label: Option<SharedString>,
    size: Size,
    loading: bool,
}

impl Progress {
    /// Create a new Progress bar.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            value: Default::default(),
            color: None,
            accessibility_label: None,
            style: StyleRefinement::default(),
            size: Size::default(),
            loading: false,
        }
    }

    /// Enable indeterminate loading animation.
    ///
    /// When `loading` is `true`, the `value` is ignored and an infinite
    /// sliding animation is shown instead.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// Set the color of the progress bar.
    pub fn color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }

    /// Set the percentage value of the progress bar.
    ///
    /// The value should be between 0.0 and 100.0. Values outside the range are
    /// clamped, and `NaN` is treated as `0.0`.
    pub fn value(mut self, value: f32) -> Self {
        self.value = if value.is_nan() {
            0.
        } else {
            value.clamp(0., 100.)
        };
        self
    }

    /// Set the accessible name exposed by the progress indicator.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }
}

impl Styled for Progress {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Sizable for Progress {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for Progress {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let bg = self
            .color
            .map(Background::from)
            .unwrap_or(cx.theme().tokens.progress_bar.into());
        let value = self.value;
        let loading = self.loading;
        let accessibility_label = self.accessibility_label;
        let reduce_motion = cx.reduce_motion();
        let rtl = LayoutDirection::global(cx).is_rtl();

        let radius = self.style.corner_radii.clone();
        let mut inner_style = StyleRefinement::default();
        inner_style.corner_radii = radius;

        let (height, pill_radius) = match self.size {
            Size::XSmall => (px(4.), px(2.)),
            Size::Small => (px(6.), px(3.)),
            Size::Medium => (px(8.), px(4.)),
            Size::Large => (px(10.), px(5.)),
            Size::Size(s) => (s, s / 2.),
        };
        // The bar reads as a pill of half its own height, and squares off with
        // the rest of the UI when the theme has no radius.
        let radius = if cx.theme().radius.is_zero() {
            px(0.)
        } else {
            pill_radius
        };

        if let Some(indicator) = ProgressIndicatorContext::new(
            ProgressIndicatorVariant::Bar,
            Size::Size(height),
            self.color.unwrap_or(cx.theme().progress_bar),
            (!loading).then_some(value),
            rtl,
        )
        .render(window, cx)
        {
            return BaseProgress::new(self.id)
                .value(value)
                .indeterminate(loading)
                .when_some(accessibility_label, |this, label| {
                    this.accessibility_label(label)
                })
                .w_full()
                .relative()
                .h(height)
                .rounded(radius)
                .refine_style(&self.style)
                .child(gpui::div().absolute().size_full().child(indicator))
                .into_any_element();
        }

        let animated_value = transition(
            (self.id.clone(), "indicator"),
            value,
            Transition::new(cx.theme().motion_tokens().duration_normal)
                .easing(cx.theme().motion_tokens().easing_move.clone()),
            window,
            cx,
        );

        BaseProgress::new(self.id)
            .value(value)
            .indeterminate(loading)
            .when_some(accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .w_full()
            .relative()
            .h(height)
            .rounded(radius)
            .refine_style(&self.style)
            .child(
                ProgressTrack::new()
                    .absolute()
                    .size_full()
                    .bg(bg.opacity(0.2))
                    .rounded(radius)
                    .refine_style(&inner_style),
            )
            .child(
                ProgressIndicator::new()
                    .absolute()
                    .top_0()
                    // Progress fills from the start edge: the right in RTL.
                    .inset_s(px(0.), cx)
                    .h_full()
                    .bg(bg)
                    .rounded(radius)
                    .refine_style(&inner_style)
                    .map(|this| {
                        if loading && !reduce_motion {
                            this.with_animation(
                                "progress-loading",
                                Animation::new(Duration::from_secs(1)).repeat(),
                                move |this, delta| {
                                    let start =
                                        relative(ease_in_out(((delta - 0.5) / 0.5).clamp(0., 1.)));
                                    let end = relative(ease_in_out(1.0 - delta));
                                    if rtl {
                                        this.when(delta > 0.5, |this| this.right(start)).left(end)
                                    } else {
                                        this.when(delta > 0.5, |this| this.left(start)).right(end)
                                    }
                                },
                            )
                            .into_any_element()
                        } else if loading {
                            this.left(relative(0.325))
                                .right(relative(0.325))
                                .into_any_element()
                        } else {
                            this.w(relative((animated_value / 100.).clamp(0., 1.)))
                                .into_any_element()
                        }
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_finite_values_clamp_to_the_range() {
        assert_eq!(Progress::new("progress").value(f32::NAN).value, 0.);
        assert_eq!(Progress::new("progress").value(f32::INFINITY).value, 100.);
        assert_eq!(Progress::new("progress").value(f32::NEG_INFINITY).value, 0.);
    }

    /// One `NaN` used to poison the transition state: the indicator stayed
    /// empty even after a later valid value.
    #[gpui::test]
    fn a_nan_value_does_not_poison_the_indicator(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, div, px};
        use std::cell::Cell;
        use std::rc::Rc;
        use std::time::Duration;

        struct Harness {
            value: Rc<Cell<f32>>,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(100.))
                    .h(px(8.))
                    .child(Progress::new("progress").value(self.value.get()))
            }
        }

        cx.update(crate::init);
        let value = Rc::new(Cell::new(100.));
        let (view, mut cx) = cx.add_window_view({
            let value = value.clone();
            move |_, _| Harness { value }
        });

        let indicator_width = |cx: &mut gpui::VisualTestContext| {
            // GPUI Fast reuses views nobody notified, so the harness is told
            // to render again before each draw. The first draw retargets the
            // transition, the second samples it once the clock has moved past
            // the transition duration. A running transition asks for the next
            // animation frame, which notifies the view; tests have no frame
            // loop to deliver it, so that notify is made here by hand.
            let draw = |cx: &mut gpui::VisualTestContext| {
                cx.update(|window, cx| {
                    view.update(cx, |_, cx| cx.notify());
                    window.draw(cx).clear(cx);
                });
            };
            draw(cx);
            cx.executor().advance_clock(Duration::from_secs(1));
            draw(cx);
            cx.update(|window, _| {
                let scale = window.scale_factor();
                window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| {
                        quad.background
                            .as_solid()
                            .is_some_and(|color| color.a > 0.9)
                    })
                    .map(|quad| quad.bounds.size.width.as_f32() / scale)
                    .fold(0., f32::max)
            })
        };

        assert_eq!(indicator_width(&mut cx), 100.);
        value.set(f32::NAN);
        assert_eq!(indicator_width(&mut cx), 0., "NaN clamps to 0%");
        value.set(50.);
        assert_eq!(
            indicator_width(&mut cx),
            50.,
            "the indicator must recover after a non-finite value"
        );
    }

    #[test]
    fn stores_an_explicit_accessibility_label() {
        let plain = Progress::new("upload");
        assert_eq!(plain.accessibility_label, None);

        let named = Progress::new("upload").accessibility_label("Upload progress");
        assert_eq!(
            named.accessibility_label.as_deref(),
            Some("Upload progress")
        );
    }
}
