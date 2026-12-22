use gpui::{
    App, Hsla, ImageSource, InteractiveElement, Interactivity, IntoElement, ObjectFit,
    ParentElement as _, RenderOnce, SharedString, StyleRefinement, Styled, StyledImage as _,
    Window, div, prelude::FluentBuilder,
};
use gpui_base::{Avatar as BaseAvatar, AvatarFallback, AvatarImage, TestTextExt as _};

use crate::{
    ActiveTheme, Icon, IconName, Sizable, Size, StyledExt, ThemeStyled as _,
    avatar::{AvatarSized as _, avatar_size},
    oklch,
};

/// User avatar element.
///
/// We can use [`Sizable`] trait to set the size of the avatar (see also: [`avatar_size`] about the size in pixels).
#[derive(IntoElement)]
pub struct Avatar {
    base: BaseAvatar,
    style: StyleRefinement,
    src: Option<ImageSource>,
    name: Option<SharedString>,
    short_name: SharedString,
    placeholder: Icon,
    size: Size,
}

impl Avatar {
    pub fn new() -> Self {
        Self {
            base: BaseAvatar::new(),
            style: StyleRefinement::default(),
            src: None,
            name: None,
            short_name: SharedString::default(),
            placeholder: Icon::new(IconName::User),
            size: Size::Medium,
        }
    }

    /// Set to use image source for the avatar.
    ///
    /// The picture covers the avatar: one that is not square is cropped to
    /// its center.
    pub fn src(mut self, source: impl Into<ImageSource>) -> Self {
        self.src = Some(source.into());
        self
    }

    /// Set name of the avatar user, if `src` is none, will use this name as placeholder.
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        let name: SharedString = name.into();
        let short: SharedString = extract_text_initials(&name).into();

        self.name = Some(name);
        self.short_name = short;
        self
    }

    /// Set placeholder icon, default: [`IconName::User`]
    pub fn placeholder(mut self, icon: impl Into<Icon>) -> Self {
        self.placeholder = icon.into();
        self
    }
}

impl Sizable for Avatar {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for Avatar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl InteractiveElement for Avatar {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl RenderOnce for Avatar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let corner_radii = self.style.corner_radii.clone();
        let mut inner_style = StyleRefinement::default();
        inner_style.corner_radii = corner_radii.clone();

        let identity = self
            .name
            .is_some()
            .then(|| IdentityColor::new(&self.short_name, cx));

        // The tinted outline belongs to the initials. An image, or the anonymous
        // placeholder, keeps the neutral border.
        let border_color = match (identity, &self.src) {
            (Some(identity), None) => identity.border,
            _ => cx.theme().border,
        };

        // The fallback is also the image's error view, so a picture that cannot
        // load leaves the initials (or the placeholder) instead of an empty
        // circle. It may be built twice, so it only captures values it clones.
        let radius_full = cx.theme().radius_full();
        let size = self.size;
        let short_name = self.short_name.clone();
        let placeholder = self.placeholder.clone();
        let fallback = move || {
            let mut inner_style = StyleRefinement::default();
            inner_style.corner_radii = corner_radii.clone();

            AvatarFallback::new()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius_full)
                .overflow_hidden()
                .when_none(&identity, |this| {
                    this.text_size(avatar_size(size) * 0.6)
                        .child(placeholder.clone())
                })
                .when_some(identity, |this, identity| {
                    this.bg(identity.background)
                        .text_color(identity.foreground)
                        .child(
                            div()
                                .avatar_text_size(size)
                                .test_text(short_name.clone())
                                .child(short_name.clone()),
                        )
                })
                .refine_style(&inner_style)
        };

        // The name is the avatar's alternative text, as an `<img alt>` is.
        let name = self.name.clone();
        self.base
            .size(avatar_size(self.size))
            .flex_shrink_0()
            .rounded_full_style(cx)
            .overflow_hidden()
            .bg(cx.theme().tokens.secondary)
            .text_color(cx.theme().background)
            .border_1()
            .border_color(border_color)
            .fallback(fallback())
            .when_some(self.src, |this, src| {
                this.image(
                    // GPUI gives an image without an aspect ratio its
                    // picture's own, which lays a portrait out taller than
                    // the avatar. The square image is then covered, so a
                    // picture that is not square is cropped to its center.
                    AvatarImage::new(src)
                        .size_full()
                        .aspect_square()
                        .object_fit(ObjectFit::Cover)
                        .rounded_full_style(cx)
                        .refine_style(&inner_style)
                        .with_fallback(move || fallback().into_any_element()),
                )
            })
            .refine_style(&self.style)
            .map(|this| match name {
                Some(name) => this.test_alt_text(name).into_any_element(),
                None => this.into_any_element(),
            })
    }
}

/// The colors a name-based fallback draws itself in, picked from the initials so
/// the same person always gets the same ones.
///
/// The ring is 12 evenly spaced OkLCH hues at a fixed lightness and chroma.
/// Unlike an HSL rotation, which changes perceived brightness as it turns, that
/// keeps every avatar at one visual weight and its text legible on every hue.
#[derive(Debug, Clone, Copy, PartialEq)]
struct IdentityColor {
    background: Hsla,
    foreground: Hsla,
    border: Hsla,
}

impl IdentityColor {
    const HUES: u64 = 12;
    const HUE_STEP: f32 = 360. / Self::HUES as f32;

    fn new(short_name: &SharedString, cx: &App) -> Self {
        let hue = (gpui::hash(short_name) % Self::HUES) as f32 * Self::HUE_STEP;
        Self::from_hue(hue, cx.theme().is_dark())
    }

    fn from_hue(hue: f32, is_dark: bool) -> Self {
        // Background and foreground hold WCAG AA against each other, and the
        // border carries the most chroma sRGB has at its lightness for every
        // hue. Both are pinned by the tests below.
        let (background, foreground, border) = if is_dark {
            (
                oklch(0.30, 0.05, hue),
                oklch(0.82, 0.11, hue),
                oklch(0.36, 0.06, hue),
            )
        } else {
            (
                oklch(0.97, 0.032, hue),
                oklch(0.50, 0.145, hue),
                oklch(0.89, 0.05, hue),
            )
        };

        Self {
            background,
            foreground,
            border,
        }
    }
}

fn extract_text_initials(text: &str) -> String {
    let text = text.trim();
    let mut result = text
        .split_whitespace()
        .flat_map(|word| word.chars().next().map(|c| c.to_string()))
        .take(2)
        .collect::<Vec<String>>()
        .join("");

    if result.chars().count() == 1 {
        result = text.chars().take(2).collect::<String>();
    }

    result.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Rgba;

    /// WCAG 2.1 relative luminance.
    fn luminance(color: Hsla) -> f32 {
        let channel = |c: f32| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };

        let rgb: Rgba = color.into();
        0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
    }

    fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        let (lighter, darker) = if a > b { (a, b) } else { (b, a) };
        (lighter + 0.05) / (darker + 0.05)
    }

    fn ring(is_dark: bool) -> impl Iterator<Item = (f32, IdentityColor)> {
        (0..IdentityColor::HUES).map(move |step| {
            let hue = step as f32 * IdentityColor::HUE_STEP;
            (hue, IdentityColor::from_hue(hue, is_dark))
        })
    }

    #[test]
    fn identity_colors_stay_legible_on_every_hue() {
        for is_dark in [false, true] {
            for (hue, color) in ring(is_dark) {
                let ratio = contrast_ratio(color.foreground, color.background);

                assert!(
                    ratio >= 4.5,
                    "hue {hue} (dark: {is_dark}) has contrast {ratio:.2}, below WCAG AA"
                );
            }
        }
    }

    /// A color pushed past what sRGB holds at its lightness comes back clamped
    /// to the gamut edge, which HSL reports as full saturation. The border
    /// carries the most chroma that clears this on every hue; raising it would
    /// silently flatten a third of the ring.
    #[test]
    fn identity_borders_stay_inside_the_srgb_gamut() {
        for is_dark in [false, true] {
            for (hue, color) in ring(is_dark) {
                assert!(
                    color.border.s < 1.,
                    "border at hue {hue} (dark: {is_dark}) is clamped to the sRGB gamut edge"
                );
            }
        }
    }

    #[test]
    fn test_avatar_text_initials() {
        assert_eq!(extract_text_initials(&"Jason Lee"), "JL".to_string());
        assert_eq!(extract_text_initials(&"Foo Bar Dar"), "FB".to_string());
        assert_eq!(extract_text_initials(&"huacnlee"), "HU".to_string());
        // A multi-byte initial is still one character: a one-word name
        // takes its first two characters like an ASCII one.
        assert_eq!(extract_text_initials(&"Élodie"), "ÉL".to_string());
        // Space around the name, or a tab or newline between its words, is
        // not part of an initial.
        assert_eq!(extract_text_initials(&" jason "), "JA".to_string());
        assert_eq!(extract_text_initials(&"Jason\tLee"), "JL".to_string());
        assert_eq!(extract_text_initials(&"Jason\nLee"), "JL".to_string());
    }

    /// A portrait and a landscape picture each fill the avatar, cropped to
    /// their center. Laid out at its own shape, a portrait ran past the
    /// avatar's bottom edge; contained in the avatar, a picture leaves a bar
    /// of background at two sides.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_picture_that_is_not_square_covers_the_avatar(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, SharedUri, px};

        struct Pictures(Vec<ImageSource>);

        impl Render for Pictures {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().children(
                    self.0
                        .iter()
                        .map(|source| Avatar::new().src(source.clone()).with_size(px(24.))),
                )
            }
        }

        let sources = [(240, 320), (320, 240)]
            .map(|(width, height)| {
                gpui_base::test_support::sized_image_source(width, height)(&SharedUri::from(
                    format!("{width}x{height}.png"),
                ))
            })
            .to_vec();
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Pictures(sources));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, _| {
            let sprites = &window.rendered_scene().polychrome_sprites;
            assert_eq!(sprites.len(), 2, "both pictures are painted");
            for sprite in sprites {
                assert_eq!(
                    sprite.bounds, sprite.content_mask.bounds,
                    "the picture fills the avatar"
                );
            }
        });
    }

    /// A picture that fails to load leaves the initials showing. The image
    /// slot used to win over the fallback even after the load failed, so a
    /// broken URL painted an empty circle.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_broken_picture_falls_back_to_the_initials(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, px};

        struct Broken;

        impl Render for Broken {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Avatar::new()
                    .name("Jason Lee")
                    .src("https://example.com/missing.png")
                    .with_size(px(48.))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Broken);
        // The first frame starts the load; the test's HTTP client answers
        // 404, and the second frame draws the error view.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, _| {
            let initials = gpui_base::test_support::texts(window)
                .into_iter()
                .find(|text| text.text() == "JL")
                .expect("the initials paint after the picture fails");
            assert!(initials.visible(), "the initials show inside the avatar");
        });
    }

    #[gpui::test]
    fn test_avatar_builder(_cx: &mut gpui::TestAppContext) {
        let avatar = Avatar::new()
            .name("Jason Lee")
            .placeholder(Icon::new(IconName::User))
            .large();

        assert_eq!(avatar.name, Some(SharedString::from("Jason Lee")));
        assert_eq!(avatar.short_name, SharedString::from("JL"));
        assert_eq!(avatar.size, Size::Large);
    }
}
