use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable, Size, ThemeRegistry,
    button::Button,
    progress::{Progress, ProgressCircle, ProgressIndicatorContext, ProgressIndicatorVariant},
    spinner::{LoadingIndicatorContext, RefreshIndicator, Spinner},
    v_flex,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext, Context, Entity, Focusable,
    InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, bounce, div,
    ease_in_out, ease_out_quint, linear, prelude::FluentBuilder as _, px, relative,
};

use crate::{ChangeStorySize, section, story_toolbar};

const INDICATOR_DURATION: Duration = Duration::from_secs(1);
const INDICATOR_MIN_OPACITY: f32 = 0.35;
const THEME_INDICATOR_TITLE: &str = "Theme indicator";
const THEME_INDICATOR_DESCRIPTION: &str =
    "Replace the active theme's default indicator across components.";
const USE_THEME_INDICATOR_LABEL: &str = "Use theme indicator";
const USE_DEFAULT_INDICATOR_LABEL: &str = "Use default indicator";
const WORKING_LABEL: &str = "Working";

fn theme_indicator(indicator: LoadingIndicatorContext, _: &mut Window, _: &mut App) -> AnyElement {
    Icon::new(IconName::LoaderCircle)
        .with_size(indicator.size())
        .when_some(indicator.color(), |icon, color| icon.text_color(color))
        .with_animation(
            "theme-indicator",
            Animation::new(INDICATOR_DURATION).repeat(),
            |icon, progress| {
                let pulse = (progress * std::f32::consts::TAU).cos().abs();
                icon.opacity(INDICATOR_MIN_OPACITY + (1. - INDICATOR_MIN_OPACITY) * pulse)
            },
        )
        .into_any_element()
}

fn theme_progress(indicator: ProgressIndicatorContext, _: &mut Window, _: &mut App) -> AnyElement {
    let value = indicator.value().unwrap_or(35.) / 100.;
    div()
        .relative()
        .size_full()
        .bg(indicator.color().opacity(0.2))
        .child(div().absolute().bg(indicator.color()).map(|fill| {
            match indicator.variant() {
                ProgressIndicatorVariant::Bar => fill
                    .h_full()
                    .w(relative(value))
                    .when(indicator.is_rtl(), |fill| fill.right_0()),
                _ => fill.w_full().h(relative(value)).bottom_0(),
            }
        }))
        .into_any_element()
}

pub struct SpinnerStory {
    focus_handle: gpui_kit::FocusHandle,
    value: f32,
    size: Size,
}

impl super::Story for SpinnerStory {
    fn title() -> &'static str {
        "Spinner"
    }

    fn description() -> &'static str {
        "Displays an spinner showing the completion progress of a task."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl SpinnerStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }

    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            value: 50.,
            size: Size::Medium,
        }
    }

    pub fn set_value(&mut self, value: f32) {
        self.value = value;
    }
}

impl Focusable for SpinnerStory {
    fn focus_handle(&self, _: &gpui_kit::App) -> gpui_kit::FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SpinnerStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_3()
            .on_action(cx.listener(|this, action: &ChangeStorySize, _, cx| {
                this.size = action.0;
                cx.notify();
            }))
            .child(story_toolbar(self.size))
            .child(
                section(THEME_INDICATOR_TITLE)
                    .description(THEME_INDICATOR_DESCRIPTION)
                    .gap_x_2()
                    .child(
                        Button::new("use-theme-indicator")
                            .label(USE_THEME_INDICATOR_LABEL)
                            .on_click(|_, _, cx| {
                                let theme = cx.theme().theme_name().clone();
                                let registry = ThemeRegistry::global_mut(cx);
                                registry.set_loading_indicator(theme.clone(), theme_indicator);
                                registry.set_refresh_indicator(theme.clone(), theme_indicator);
                                registry.set_progress_indicator(theme, theme_progress);
                            }),
                    )
                    .child(
                        Button::new("restore-theme-indicator")
                            .label(USE_DEFAULT_INDICATOR_LABEL)
                            .on_click(|_, _, cx| {
                                let theme = cx.theme().theme_name().clone();
                                let registry = ThemeRegistry::global_mut(cx);
                                registry.remove_loading_indicator(&theme);
                                registry.remove_refresh_indicator(&theme);
                                registry.remove_progress_indicator(&theme);
                            }),
                    )
                    .child(Spinner::new().with_size(self.size))
                    .child(RefreshIndicator::new().with_size(self.size))
                    .child(
                        ProgressCircle::new("theme-progress")
                            .value(self.value)
                            .with_size(self.size),
                    )
                    .child(
                        div()
                            .w_32()
                            .child(Progress::new("theme-progress-bar").value(self.value)),
                    )
                    .child(
                        Button::new("theme-loading-button")
                            .loading(true)
                            .label(WORKING_LABEL),
                    ),
            )
            .child(
                section("Default")
                    .description("An indeterminate loading indicator.")
                    .gap_x_2()
                    .child(Spinner::new().with_size(self.size)),
            )
            .child(
                section("Color")
                    .description("Use a color that suits the surrounding status.")
                    .gap_x_2()
                    .child(Spinner::new().with_size(self.size).color(cx.theme().blue))
                    .child(Spinner::new().with_size(self.size).color(cx.theme().green)),
            )
            .child(
                section("Custom size")
                    .description("A fixed pixel size is also supported.")
                    .gap_x_2()
                    .child(Spinner::new().with_size(px(64.))),
            )
            .child(
                section("Icon")
                    .description("Replace the default spinner glyph.")
                    .gap_x_2()
                    .child(
                        Spinner::new()
                            .with_size(self.size)
                            .icon(IconName::LoaderCircle),
                    )
                    .child(
                        Spinner::new()
                            .with_size(self.size)
                            .icon(IconName::LoaderCircle)
                            .color(cx.theme().cyan),
                    ),
            )
            .child(
                section("Easing")
                    .description("Customize the rotation timing curve.")
                    .gap_x_2()
                    .child(
                        Spinner::new()
                            .with_size(self.size)
                            .icon(IconName::Loader)
                            .ease(linear),
                    )
                    .child(
                        Spinner::new()
                            .with_size(self.size)
                            .icon(IconName::Loader)
                            .ease(bounce(ease_in_out)),
                    )
                    .child(
                        Spinner::new()
                            .with_size(self.size)
                            .icon(IconName::Loader)
                            .ease(ease_out_quint()),
                    ),
            )
    }
}
