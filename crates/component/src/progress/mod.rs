mod progress;
mod progress_circle;

pub use progress::Progress;
pub use progress_circle::ProgressCircle;

use crate::{Size, Theme, ThemeRegistry};
use gpui::{AnyElement, App, Hsla, Window};

/// The layout supplied by the existing progress component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProgressIndicatorVariant {
    /// A compact square, used by `ProgressCircle`.
    Compact,
    /// A horizontal track, used by `Progress`.
    Bar,
}

/// Presentation requested from a theme's shared progress renderer.
///
/// The component owns layout, identity and numeric accessibility. The returned
/// artwork fills that layout and owns its animation and reduced-motion policy.
#[derive(Clone, Copy, Debug)]
pub struct ProgressIndicatorContext {
    variant: ProgressIndicatorVariant,
    size: Size,
    color: Hsla,
    value: Option<f32>,
    rtl: bool,
}

impl ProgressIndicatorContext {
    pub(crate) fn new(
        variant: ProgressIndicatorVariant,
        size: Size,
        color: Hsla,
        value: Option<f32>,
        rtl: bool,
    ) -> Self {
        Self {
            variant,
            size,
            color,
            value,
            rtl,
        }
    }

    /// The compact or horizontal layout the renderer should fill.
    pub fn variant(&self) -> ProgressIndicatorVariant {
        self.variant
    }

    /// Resolved square side for compact progress, or track height for a bar.
    pub fn size(&self) -> Size {
        self.size
    }

    /// The explicit color or the active theme's progress color.
    pub fn color(&self) -> Hsla {
        self.color
    }

    /// Actual measured percentage in `0.0..=100.0`, or `None` when indeterminate.
    /// The renderer owns interpolation; reduced motion must not hide value changes.
    pub fn value(&self) -> Option<f32> {
        self.value
    }

    /// Whether a horizontal track should fill from right to left.
    pub fn is_rtl(&self) -> bool {
        self.rtl
    }

    pub(crate) fn render(self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let renderer = cx.try_global::<Theme>().and_then(|theme| {
            cx.try_global::<ThemeRegistry>()?
                .progress_indicator(theme.theme_name())
        })?;
        Some(renderer.render(self, window, cx))
    }
}

#[cfg(test)]
mod theme_indicator_tests {
    use super::*;
    use crate::{
        ActiveTheme as _, Sizable as _,
        spinner::{RefreshIndicator, Spinner},
    };
    use gpui::{
        Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, div, px,
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    struct Host {
        value: f32,
        loading: bool,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(200.))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    Progress::new("bar")
                        .value(self.value)
                        .loading(self.loading)
                        .accessibility_label("Download"),
                )
                .child(
                    ProgressCircle::new("compact")
                        .value(self.value)
                        .loading(self.loading)
                        .accessibility_label("Download")
                        .with_size(px(40.)),
                )
                .child(Spinner::new())
                .child(RefreshIndicator::new())
        }
    }

    #[gpui::test]
    fn progress_theme_preserves_values_layout_and_accessibility(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let requests = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            let name = cx.theme().theme_name().clone();
            let requests = requests.clone();
            ThemeRegistry::global_mut(cx).set_progress_indicator(name, move |context, _, _| {
                requests.borrow_mut().push(context);
                div().size_full().bg(context.color())
            });
        });
        let (host, cx) = cx.add_window_view(|_, _| Host {
            value: 0.,
            loading: false,
        });
        for rtl in [false, true] {
            cx.update(|_, cx| {
                if rtl {
                    gpui_base::LayoutDirection::Rtl.set_global(cx)
                } else {
                    gpui_base::LayoutDirection::Ltr.set_global(cx)
                }
            });
            for (input, expected, loading) in [
                (0., Some(0.), false),
                (37., Some(37.), false),
                (100., Some(100.), false),
                (150., Some(100.), false),
                (f32::NAN, Some(0.), false),
                (42., None, true),
            ] {
                requests.borrow_mut().clear();
                host.update(cx, |host, cx| {
                    host.value = input;
                    host.loading = loading;
                    cx.notify();
                });
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                let requests = requests.borrow();
                for variant in [
                    ProgressIndicatorVariant::Bar,
                    ProgressIndicatorVariant::Compact,
                ] {
                    let context = requests
                        .iter()
                        .find(|context| context.variant() == variant)
                        .expect("both layouts must dispatch");
                    assert_eq!(context.value(), expected);
                    assert_eq!(context.is_rtl(), rtl);
                    assert_eq!(
                        context.size(),
                        Size::Size(if variant == ProgressIndicatorVariant::Bar {
                            px(8.)
                        } else {
                            px(30.)
                        })
                    );
                }
                cx.update(|window, cx| {
                    for id in ["bar", "compact"] {
                        let node = gpui_base::test_support::find(window, &[], &id.into()).unwrap();
                        assert_eq!(node.role(), Some(gpui::Role::ProgressIndicator));
                        assert_eq!(node.label(), Some("Download"));
                        assert_eq!(node.numeric_value(), expected.map(f64::from));
                        if id == "bar" {
                            assert_eq!(node.bounds().size.width, px(200.));
                        }
                    }
                    assert_eq!(window.simulate_next_frame(cx), 0);
                });
            }
        }
    }

    #[gpui::test]
    fn indicator_registrations_are_independent_and_removable(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let spinner = Rc::new(Cell::new(0));
        let refresh = Rc::new(Cell::new(0));
        let progress = Rc::new(Cell::new(0));
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            let name = cx.theme().theme_name().clone();
            let spinner = spinner.clone();
            let refresh = refresh.clone();
            let progress = progress.clone();
            let registry = ThemeRegistry::global_mut(cx);
            registry.set_loading_indicator(name.clone(), move |_, _, _| {
                spinner.set(spinner.get() + 1);
                div().size_4()
            });
            registry.set_refresh_indicator(name.clone(), move |_, _, _| {
                refresh.set(refresh.get() + 1);
                div().size_4()
            });
            registry.set_progress_indicator(name, move |_, _, _| {
                progress.set(progress.get() + 1);
                div().size_full()
            });
        });
        let (_, cx) = cx.add_window_view(|_, _| Host {
            value: 50.,
            loading: false,
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert!(spinner.get() > 0 && refresh.get() > 0 && progress.get() > 0);
        let counts = (spinner.get(), refresh.get(), progress.get());
        cx.update(|_, cx| {
            let name = cx.theme().theme_name().clone();
            assert!(ThemeRegistry::global_mut(cx).remove_refresh_indicator(&name));
            assert!(!ThemeRegistry::global_mut(cx).remove_refresh_indicator(&name));
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert_eq!(refresh.get(), counts.1);
        assert!(spinner.get() > counts.0 && progress.get() > counts.2);
        let before = progress.get();
        cx.update(|_, cx| {
            let name = cx.theme().theme_name().clone();
            assert!(ThemeRegistry::global_mut(cx).remove_progress_indicator(&name));
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert_eq!(progress.get(), before);
    }
}
