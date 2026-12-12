use crate::{ActiveTheme, StyledExt};
use gpui::{
    Animation, AnimationExt, IntoElement, RenderOnce, StyleRefinement, Styled, bounce, div,
    ease_in_out,
};
use std::time::Duration;

/// A skeleton loading placeholder element.
#[derive(IntoElement)]
pub struct Skeleton {
    style: StyleRefinement,
    secondary: bool,
}

impl Skeleton {
    /// Create a new Skeleton element.
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            secondary: false,
        }
    }

    /// Set use secondary color.
    pub fn secondary(mut self) -> Self {
        self.secondary = true;
        self
    }
}

impl Styled for Skeleton {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Skeleton {
    fn render(self, _: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let base_opacity = self.style.opacity.unwrap_or(1.);
        div()
            .w_full()
            .h_4()
            .bg(if self.secondary {
                cx.theme().skeleton.opacity(0.5).into()
            } else {
                cx.theme().skeleton
            })
            .refine_style(&self.style)
            .with_animation(
                "skeleton",
                Animation::new(Duration::from_secs(2))
                    .repeat()
                    .with_easing(bounce(ease_in_out)),
                move |this, delta| {
                    let pulse = 1.0 - delta * 0.5;
                    this.opacity(base_opacity * pulse)
                },
            )
    }
}

#[cfg(test)]
mod tests {
    #[cfg(all(feature = "test-support", not(feature = "gpui-fast")))]
    use super::*;

    /// The pulse owns the animation, not the element's whole opacity: a caller
    /// that dims a placeholder with `Styled::opacity` keeps that factor, the way
    /// nested element opacity composes.
    #[cfg(all(feature = "test-support", not(feature = "gpui-fast")))]
    #[gpui::test]
    fn a_callers_opacity_is_kept_under_the_pulse(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, ParentElement as _, Render, Styled as _, Window, px};

        struct Harness;

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(200.))
                    .v_flex()
                    .child(Skeleton::new().w(px(100.)).h(px(10.)))
                    .child(Skeleton::new().w(px(100.)).h(px(10.)).opacity(0.5))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Harness);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let skeleton_alpha = cx.update(|_, cx| cx.theme().skeleton.a);
        let alphas: Vec<f32> = cx.update(|window, _| {
            window
                .painted_quads()
                .iter()
                .filter_map(|quad| quad.background.as_solid().map(|color| color.a))
                .collect()
        });

        assert_eq!(alphas.len(), 2, "only the two skeleton placeholders paint");
        // The first frame of the pulse is its fully opaque end, so each quad
        // shows exactly the opacity its caller asked for.
        assert!((alphas[0] - skeleton_alpha).abs() < 0.001);
        assert!(
            (alphas[1] - skeleton_alpha * 0.5).abs() < 0.001,
            "opacity(0.5) must survive the pulse, got {}",
            alphas[1]
        );
    }
}
