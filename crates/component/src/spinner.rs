use crate::{Icon, IconName, Sizable, Size, Theme, ThemeRegistry};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Hsla, IntoElement, ParentElement, RenderOnce,
    Styled as _, Transformation, Window, div, ease_in_out, percentage, prelude::FluentBuilder as _,
};
use std::{fmt, rc::Rc, time::Duration};

/// Presentation requested by a component using the theme's loading indicator.
///
/// The renderer owns its element and animation. It should honor the requested
/// size, inherit text color when no color is specified, and respect
/// `App::reduce_motion`.
#[derive(Clone, Copy, Debug)]
pub struct LoadingIndicatorContext {
    size: Size,
    color: Option<Hsla>,
}

impl LoadingIndicatorContext {
    /// The caller's semantic or explicit icon size.
    pub fn size(&self) -> Size {
        self.size
    }

    /// An explicit color, or `None` to inherit the surrounding text color.
    pub fn color(&self) -> Option<Hsla> {
        self.color
    }
}

type RenderIndicator<C> = dyn Fn(C, &mut Window, &mut App) -> AnyElement;

#[derive(Clone)]
pub(crate) struct IndicatorRenderer<C>(Rc<RenderIndicator<C>>);

impl<C> fmt::Debug for IndicatorRenderer<C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("IndicatorRenderer")
    }
}

impl<C: 'static> IndicatorRenderer<C> {
    pub(crate) fn new<E: IntoElement>(
        render: impl Fn(C, &mut Window, &mut App) -> E + 'static,
    ) -> Self {
        Self(Rc::new(move |indicator, window, cx| {
            render(indicator, window, cx).into_any_element()
        }))
    }

    pub(crate) fn render(&self, indicator: C, window: &mut Window, cx: &mut App) -> AnyElement {
        (self.0)(indicator, window, cx)
    }
}

/// A cycling loading spinner.
#[derive(IntoElement)]
pub struct Spinner {
    size: Size,
    icon: Icon,
    speed: Duration,
    easing: Box<dyn Fn(f32) -> f32>,
    color: Option<Hsla>,
    custom_animation: bool,
}

impl Spinner {
    /// Create a new loading spinner.
    pub fn new() -> Self {
        Self {
            size: Size::Medium,
            speed: Duration::from_secs_f64(0.8),
            easing: Box::new(ease_in_out),
            icon: Icon::new(IconName::Loader),
            color: None,
            custom_animation: false,
        }
    }

    /// Set specified icon for the spinner.
    ///
    /// Default is [`IconName::Loader`].
    ///
    /// Please ensure the icon used is suitable for a loading spinner.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = icon.into();
        self.custom_animation = true;
        self
    }

    /// Set the icon color.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    /// Set the easing function.
    pub fn ease(mut self, easing: impl Fn(f32) -> f32 + 'static) -> Self {
        self.easing = Box::new(easing);
        self.custom_animation = true;
        self
    }
}

impl Sizable for Spinner {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for Spinner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.custom_animation
            && let Some(renderer) = cx.try_global::<Theme>().and_then(|theme| {
                cx.try_global::<ThemeRegistry>()?
                    .loading_indicator(theme.theme_name())
            })
        {
            return renderer.render(
                LoadingIndicatorContext {
                    size: self.size,
                    color: self.color,
                },
                window,
                cx,
            );
        }
        div()
            .child(
                self.icon
                    .with_size(self.size)
                    .when_some(self.color, |this, color| this.text_color(color))
                    .with_animation(
                        "circle",
                        Animation::new(self.speed).repeat().with_easing(self.easing),
                        |this, delta| {
                            // Easing may overshoot `0..=1`; `percentage`
                            // accepts a fraction of one turn only.
                            this.transform(Transformation::rotate(percentage(delta.clamp(0., 1.))))
                        },
                    ),
            )
            .into_any_element()
    }
}

/// A theme-aware refresh/synchronization indicator. Render it while work is pending.
///
/// Uses the theme's refresh renderer, independently of its loading renderer.
/// Without a registration it spins the built-in refresh icon.
#[derive(IntoElement)]
pub struct RefreshIndicator {
    size: Size,
    color: Option<Hsla>,
}

impl RefreshIndicator {
    /// Creates a refresh indicator with the default icon size.
    pub fn new() -> Self {
        Self {
            size: Size::default(),
            color: None,
        }
    }

    /// Sets an explicit color; otherwise the surrounding text color is inherited.
    pub fn color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }
}

impl Sizable for RefreshIndicator {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for RefreshIndicator {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let renderer = cx.try_global::<Theme>().and_then(|theme| {
            cx.try_global::<ThemeRegistry>()?
                .refresh_indicator(theme.theme_name())
        });
        if let Some(renderer) = renderer {
            return renderer.render(
                LoadingIndicatorContext {
                    size: self.size,
                    color: self.color,
                },
                window,
                cx,
            );
        }
        Spinner::new()
            .icon(IconName::RefreshCw)
            .with_size(self.size)
            .when_some(self.color, |spinner, color| spinner.color(color))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActiveTheme as _, ThemeMode, button::Button, marker::Marker};
    use gpui::{Render, TestAppContext, px, size};
    use std::cell::{Cell, RefCell};

    struct SpinnerHost;

    impl Render for SpinnerHost {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            Spinner::new()
        }
    }

    #[gpui::test]
    fn reduced_motion_spinner_is_static_and_requests_no_frame(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let window = cx.open_window(size(px(100.), px(100.)), |_, _| SpinnerHost);
        cx.run_until_parked();

        assert_eq!(
            window
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0
        );
    }

    /// A back easing leaves `0..=1` near its end. A rotation is periodic, but
    /// `percentage` only accepts a fraction of one turn, so an overshooting
    /// easing must stay inside that range instead of tripping its assertion.
    #[gpui::test]
    fn an_overshooting_easing_stays_within_one_turn(cx: &mut TestAppContext) {
        use gpui::Context;

        fn ease_out_back(t: f32) -> f32 {
            const C1: f32 = 1.70158;
            const C3: f32 = C1 + 1.;
            1. + C3 * (t - 1.).powi(3) + C1 * (t - 1.).powi(2)
        }

        struct OvershootHost;

        impl Render for OvershootHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Spinner::new().ease(ease_out_back)
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| OvershootHost);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        // Halfway through the 0.8 s cycle the back curve is past 1.
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    fn register_indicator(cx: &mut App, calls: Rc<Cell<usize>>) {
        let name = cx.theme().theme_name().clone();
        ThemeRegistry::global_mut(cx).set_loading_indicator(name, move |_, _, cx| {
            calls.set(calls.get() + 1);
            div().size_4().bg(cx.theme().primary)
        });
    }

    #[gpui::test]
    fn theme_indicator_follows_switches_replacement_and_removal(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let light = Rc::new(Cell::new(0));
        let dark = Rc::new(Cell::new(0));
        let replacement = Rc::new(Cell::new(0));
        cx.update(|cx| register_indicator(cx, light.clone()));
        let (_, cx) = cx.add_window_view(|_, _| SpinnerHost);
        draw(cx);
        assert!(light.get() > 0);

        cx.update(|_, cx| Theme::change(ThemeMode::Dark, None, cx));
        let light_before = light.get();
        draw(cx);
        assert_eq!(
            light.get(),
            light_before,
            "unregistered themes use the built-in spinner"
        );
        cx.update(|_, cx| register_indicator(cx, dark.clone()));
        draw(cx);
        assert!(dark.get() > 0);

        cx.update(|_, cx| Theme::change(ThemeMode::Light, None, cx));
        draw(cx);
        assert!(
            light.get() > light_before,
            "switching back restores the registered renderer"
        );
        cx.update(|_, cx| {
            let name = cx.theme().theme_name().clone();
            let replacement = replacement.clone();
            ThemeRegistry::global_mut(cx).set_loading_indicator(name, move |indicator, _, _| {
                replacement.set(replacement.get() + 1);
                Spinner::new()
                    .icon(IconName::LoaderCircle)
                    .with_size(indicator.size())
            });
        });
        let light_before = light.get();
        draw(cx);
        assert!(replacement.get() > 0);
        assert_eq!(light.get(), light_before);

        cx.update(|_, cx| {
            let name = cx.theme().theme_name().clone();
            assert!(ThemeRegistry::global_mut(cx).remove_loading_indicator(&name));
        });
        let before = replacement.get();
        draw(cx);
        assert_eq!(replacement.get(), before);
    }

    #[derive(Clone, Copy, Debug)]
    enum IndicatorUse {
        Standalone,
        ButtonWithoutIcon,
        ButtonWithIcon,
        Marker,
        ExplicitIcon,
        ExplicitEasing,
        ExplicitButtonIcon,
    }

    struct ComponentHost {
        usage: IndicatorUse,
    }

    impl Render for ComponentHost {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            match self.usage {
                IndicatorUse::Standalone => Spinner::new()
                    .with_size(px(24.))
                    .color(cx.theme().primary)
                    .into_any_element(),
                IndicatorUse::ButtonWithoutIcon => Button::new("no-icon")
                    .loading(true)
                    .label("Save")
                    .into_any_element(),
                IndicatorUse::ButtonWithIcon => Button::new("with-icon")
                    .icon(IconName::Plus)
                    .loading(true)
                    .into_any_element(),
                IndicatorUse::Marker => Marker::new().loading(true).into_any_element(),
                IndicatorUse::ExplicitIcon => Spinner::new()
                    .icon(IconName::LoaderCircle)
                    .into_any_element(),
                IndicatorUse::ExplicitEasing => {
                    Spinner::new().ease(gpui::linear).into_any_element()
                }
                IndicatorUse::ExplicitButtonIcon => Button::new("explicit-icon")
                    .loading(true)
                    .loading_icon(IconName::LoaderCircle)
                    .into_any_element(),
            }
        }
    }

    #[gpui::test]
    fn components_share_theme_indicator_and_keep_explicit_overrides(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let requests = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            let requests = requests.clone();
            let name = cx.theme().theme_name().clone();
            ThemeRegistry::global_mut(cx).set_loading_indicator(name, move |indicator, _, _| {
                requests.borrow_mut().push(indicator);
                div().size_4()
            });
        });
        let (host, cx) = cx.add_window_view(|_, _| ComponentHost {
            usage: IndicatorUse::Standalone,
        });
        draw(cx);
        let first = requests.borrow()[0];
        assert_eq!(first.size(), Size::Size(px(24.)));
        assert!(first.color().is_some());

        for usage in [
            IndicatorUse::ButtonWithoutIcon,
            IndicatorUse::ButtonWithIcon,
            IndicatorUse::Marker,
        ] {
            let before = requests.borrow().len();
            host.update(cx, |host, cx| {
                host.usage = usage;
                cx.notify();
            });
            draw(cx);
            let observed = requests.borrow();
            assert!(
                observed.len() > before,
                "{usage:?} must use the theme renderer"
            );
            assert!(observed.last().unwrap().color().is_none());
        }
        for usage in [
            IndicatorUse::ExplicitIcon,
            IndicatorUse::ExplicitEasing,
            IndicatorUse::ExplicitButtonIcon,
        ] {
            let before = requests.borrow().len();
            host.update(cx, |host, cx| {
                host.usage = usage;
                cx.notify();
            });
            draw(cx);
            assert_eq!(
                requests.borrow().len(),
                before,
                "{usage:?} must keep its own renderer"
            );
        }
    }

    #[gpui::test]
    fn theme_indicator_honors_reduced_motion(cx: &mut TestAppContext) {
        let calls = Rc::new(Cell::new(0));
        cx.update(|cx| {
            crate::init(cx);
            cx.set_reduce_motion(true);
            let name = cx.theme().theme_name().clone();
            let calls = calls.clone();
            ThemeRegistry::global_mut(cx).set_loading_indicator(name, move |indicator, _, cx| {
                assert!(cx.reduce_motion());
                calls.set(calls.get() + 1);
                Icon::new(IconName::LoaderCircle)
                    .with_size(indicator.size())
                    .with_animation(
                        "theme-indicator",
                        Animation::new(Duration::from_secs(1)).repeat(),
                        |icon, progress| icon.opacity(progress),
                    )
            });
        });
        let window = cx.open_window(size(px(100.), px(100.)), |_, _| SpinnerHost);
        cx.run_until_parked();
        assert!(calls.get() > 0);
        assert_eq!(
            window
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0
        );
    }
}
