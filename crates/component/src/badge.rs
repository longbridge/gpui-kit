use gpui::{
    AnyElement, App, Hsla, IntoElement, ParentElement, RenderOnce, StyleRefinement, Styled, Window,
    div, prelude::FluentBuilder, px, relative,
};
use gpui_base::LogicalStyledExt as _;

use crate::{ActiveTheme, Icon, Sizable, Size, StyledExt, ThemeStyled as _, black, h_flex, white};

#[derive(Default, Clone)]
enum BadgeVariant {
    #[default]
    Number,
    Dot,
    Icon(Box<Icon>),
}

#[allow(unused)]
impl BadgeVariant {
    #[inline]
    fn is_icon(&self) -> bool {
        matches!(self, BadgeVariant::Icon(_))
    }

    #[inline]
    fn is_number(&self) -> bool {
        matches!(self, BadgeVariant::Number)
    }
}

/// A badge for displaying a count, dot, or icon on an element.
#[derive(IntoElement)]
pub struct Badge {
    style: StyleRefinement,
    count: usize,
    max: usize,
    variant: BadgeVariant,
    children: Vec<AnyElement>,
    color: Option<Hsla>,
    size: Size,
}

impl Badge {
    /// Create a new badge.
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            count: 0,
            max: 99,
            variant: Default::default(),
            color: None,
            children: Vec::new(),
            size: Size::default(),
        }
    }

    /// Set to use [`BadgeVariant::Dot`] to show a dot.
    pub fn dot(mut self) -> Self {
        self.variant = BadgeVariant::Dot;
        self
    }

    /// Sets the count on a number badge. A zero count hides it.
    ///
    /// A [dot](Self::dot) or [icon](Self::icon) stays visible regardless
    /// of the count or the order of the calls.
    pub fn count(mut self, count: usize) -> Self {
        self.count = count;
        self
    }

    /// Set to use [`BadgeVariant::Icon`] to show an icon.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.variant = BadgeVariant::Icon(Box::new(icon.into()));
        self
    }

    /// Set the maximum count to show (Only if [`BadgeVariant::Number`] is used).
    pub fn max(mut self, max: usize) -> Self {
        self.max = max;
        self
    }

    /// Set the color (background) of the badge.
    pub fn color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }

    /// The fill behind the count, dot or icon.
    fn background(&self, cx: &App) -> Hsla {
        self.color.unwrap_or(cx.theme().red)
    }

    /// The count, dot or icon color.
    ///
    /// The default red badge keeps white content in every theme, the platform
    /// convention for notification badges. A custom fill gets whichever of
    /// black and white reads best on it.
    fn content_color(&self, cx: &App) -> Hsla {
        match self.color {
            Some(color) => readable_color_on(cx.theme().background.blend(color)),
            None => white(),
        }
    }
}

impl ParentElement for Badge {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Sizable for Badge {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for Badge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let visible = match self.variant {
            BadgeVariant::Number => self.count > 0,
            BadgeVariant::Dot | BadgeVariant::Icon(_) => true,
        };

        let background = self.background(cx);
        let content_color = self.content_color(cx);

        let (size, text_size) = match self.size {
            Size::Large => (px(24.), px(14.)),
            Size::Medium | Size::Size(_) => (px(16.), px(10.)),
            Size::Small | Size::XSmall => (px(10.), px(8.)),
        };

        div()
            .relative()
            .refine_style(&self.style)
            .children(self.children)
            .when(visible, |this| {
                this.child(
                    h_flex()
                        .absolute()
                        .justify_center()
                        .items_center()
                        .rounded_full_style(cx)
                        .bg(background)
                        .text_color(content_color)
                        .text_size(text_size)
                        .map(|this| match self.variant {
                            BadgeVariant::Dot => this.top_0().inset_e(px(0.), cx).size(px(6.)),
                            BadgeVariant::Number => {
                                let count = if self.count > self.max {
                                    format!("{}+", self.max)
                                } else {
                                    self.count.to_string()
                                };

                                let (top, left) = match self.size {
                                    Size::Large => (px(2.), -px(count.len() as f32)),
                                    Size::Medium | Size::Size(_) => {
                                        (-px(3.), -px(3.) * count.len())
                                    }
                                    Size::Small | Size::XSmall => (-px(4.), -px(4.) * count.len()),
                                };

                                this.top(top)
                                    .inset_e(left, cx)
                                    .py_0p5()
                                    .px_0p5()
                                    .min_w_3p5()
                                    .text_size(px(10.))
                                    .line_height(relative(1.))
                                    .child(count)
                            }
                            BadgeVariant::Icon(icon) => this
                                .inset_e(px(0.), cx)
                                .bottom_0()
                                .size(size)
                                .border_1()
                                .border_color(cx.theme().background)
                                .child(*icon),
                        }),
                )
            })
    }
}

/// The text color with more contrast against `background` (WCAG relative
/// luminance).
///
/// A badge can be filled with any theme or custom color, and white content on a
/// light fill -- the dark theme's red, or yellow and green in either theme -- is
/// hard to read. The content is drawn in whichever of black and white contrasts
/// more, the rule text marks use.
pub(crate) fn readable_color_on(background: Hsla) -> Hsla {
    fn channel(value: f32) -> f32 {
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }
    let rgb = background.to_rgb();
    let luminance = 0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b);
    // Contrast with black is (L + 0.05) / 0.05 and with white 1.05 / (L + 0.05);
    // they are equal where (L + 0.05)^2 = 0.0525.
    if (luminance + 0.05) * (luminance + 0.05) > 0.0525 {
        black()
    } else {
        white()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    /// WCAG 2.1 relative luminance.
    fn luminance(color: Hsla) -> f32 {
        fn channel(value: f32) -> f32 {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        }
        let rgb = color.to_rgb();
        0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
    }

    fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        let (lighter, darker) = if a > b { (a, b) } else { (b, a) };
        (lighter + 0.05) / (darker + 0.05)
    }

    fn assert_readable(cx: &App, name: &str, badge: &Badge) {
        let background = badge.background(cx);
        let content = badge.content_color(cx);
        let ratio = contrast_ratio(background, content);
        assert!(
            ratio >= 4.5,
            "{name}: content {content:?} on {background:?} is {ratio:.2}:1, below WCAG AA"
        );
    }

    #[gpui::test]
    fn translucent_badges_use_the_visible_fill(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for (mode, mut color) in [
            (crate::ThemeMode::Dark, white()),
            (crate::ThemeMode::Light, black()),
        ] {
            color.a = 0.1;
            cx.update(|cx| {
                crate::Theme::change(mode, None, cx);
                let badge = Badge::new().count(3).color(color);
                let visible = cx.theme().background.blend(color);
                assert!(contrast_ratio(visible, badge.content_color(cx)) >= 4.5);
            });
        }
    }

    #[gpui::test]
    fn every_custom_badge_color_keeps_its_content_readable(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for mode in [crate::ThemeMode::Light, crate::ThemeMode::Dark] {
            cx.update(|cx| crate::Theme::change(mode, None, cx));
            cx.update(|cx| {
                let theme = cx.theme();
                let colors = [
                    ("red", theme.red),
                    ("blue", theme.blue),
                    ("yellow", theme.yellow),
                    ("green", theme.green),
                    ("cyan", theme.cyan),
                    ("primary", theme.primary),
                    ("background", theme.background),
                    ("foreground", theme.foreground),
                    ("white", white()),
                    ("black", black()),
                ];
                assert_eq!(
                    Badge::new().content_color(cx),
                    white(),
                    "default ({mode:?}) badge keeps white content"
                );
                for (name, color) in colors {
                    assert_readable(
                        cx,
                        &format!("{name} ({mode:?})"),
                        &Badge::new().color(color),
                    );
                }
            });
        }
    }

    #[test]
    fn a_count_leaves_a_dot_or_icon_in_place() {
        for count in [0, 1] {
            assert!(matches!(
                Badge::new().dot().count(count).variant,
                BadgeVariant::Dot
            ));
            assert!(matches!(
                Badge::new().count(count).dot().variant,
                BadgeVariant::Dot
            ));
            assert!(
                Badge::new()
                    .icon(crate::IconName::Check)
                    .count(count)
                    .variant
                    .is_icon()
            );
            assert!(
                Badge::new()
                    .count(count)
                    .icon(crate::IconName::Check)
                    .variant
                    .is_icon()
            );
        }
    }

    /// Whatever fill a caller picks, its content stays at WCAG AA.
    #[test]
    fn any_fill_keeps_its_content_readable() {
        for hue in (0..360).step_by(15) {
            for saturation in [0., 0.25, 0.5, 0.75, 1.] {
                for lightness in (0..=100).step_by(5) {
                    let background = crate::hsl(hue as f32, saturation, lightness as f32 / 100.);
                    let ratio = contrast_ratio(background, readable_color_on(background));
                    assert!(
                        ratio >= 4.5,
                        "hsl({hue}, {saturation}, {lightness}%) is {ratio:.2}:1"
                    );
                }
            }
        }
    }
}
