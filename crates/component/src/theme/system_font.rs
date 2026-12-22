//! Keeps the theme's UI family on the font GPUI actually draws it with.
//!
//! The default UI family is the virtual `.SystemUIFont`, which GPUI maps to a
//! platform name and, when that name is not installed, resolves through its
//! own fallback stack. The fallback works, but it is paid for on every text
//! run of every frame: the failed lookup is cached as an error that is
//! formatted and allocated again each time it is hit, once per entry of the
//! stack that is missing too. On Linux the mapped name is one most desktops
//! do not ship, so this is the common case there.
//!
//! This probe asks GPUI once which family `.SystemUIFont` lands on and, when
//! that is an installed family rather than the system font itself, names it
//! on the theme directly, so every later lookup hits the cache and the text
//! is drawn exactly as before. A family the application or a theme file
//! chose explicitly is used as-is.
//!
//! The family it lands on must also have a bold face of its own. GPUI draws
//! a variable font at the weight its default face declares, whatever weight
//! the text asks for, so a family whose only face is variable (Ubuntu and
//! Ubuntu Sans on Ubuntu 24.04) draws every semibold heading as regular
//! text. Such a family is passed over for the first common Linux family that
//! has one, and kept only when none of them is installed.
//!
//! GPUI panics when neither `.SystemUIFont` nor any family of its fallback
//! stack is installed. On the web the text system starts with no fonts at
//! all and only sees the ones the application adds, usually after `init`, so
//! the probe does nothing while no font is installed: there would be nothing
//! to name anyway.
//!
//! One caveat of asking by resolution: a stub text system (the headless
//! tests') resolves every family to the same font, whose name is whichever
//! family registered first, and that is indistinguishable — without
//! enumerating fonts — from a real machine whose system font resolves
//! through the fallback stack, where naming is exactly the point. On a stub
//! the probe may therefore name an arbitrary family; a theme applied after
//! `init` overwrites it, as applications that set their own UI font do.

use gpui::{App, SharedString, font};

use super::mono_font::no_fonts_installed;

/// The virtual family GPUI resolves on every platform.
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

/// Families tried, in order, when the system font lands on a family without
/// a bold face: the ones Linux desktops ship with separate weights.
const BOLD_ALTERNATES: &[&str] = &["Noto Sans", "DejaVu Sans", "Liberation Sans"];

/// Replaces `.SystemUIFont` on the global theme with the installed family GPUI
/// resolves it to, when that differs. Any other family is left alone.
pub(super) fn resolve_default_font(cx: &mut App) {
    if cx.global::<super::Theme>().font_family != SYSTEM_UI_FONT {
        return;
    }
    if no_fonts_installed(cx) {
        return;
    }
    let text_system = cx.text_system();
    let resolved = text_system
        .get_font_for_id(text_system.resolve_font(&font(SYSTEM_UI_FONT)))
        .map(|font| font.family);
    let Some(family) = substitute(SYSTEM_UI_FONT, resolved.as_deref()) else {
        return;
    };
    let family = with_bold_face(family, BOLD_ALTERNATES, |family| has_bold_face(cx, family));
    tracing::info!("UI font {SYSTEM_UI_FONT:?} resolves to {family:?}, naming it on the theme.");
    cx.global_mut::<super::Theme>().font_family = family;
}

/// The family to name instead of `requested`: the one GPUI resolved it to,
/// when that is a different family — an installed one by construction, on
/// a platform that has any font at all.
fn substitute(requested: &str, resolved: Option<&str>) -> Option<SharedString> {
    resolved
        .filter(|resolved| *resolved != requested)
        .map(|resolved| resolved.to_string().into())
}

/// Whether `family` has a bold face of its own: its regular and bold
/// requests resolve to different fonts. A family that is not installed
/// resolves both to the same fallback, and so does one whose only face is
/// variable.
fn has_bold_face(cx: &App, family: &str) -> bool {
    let text_system = cx.text_system();
    text_system.resolve_font(&font(family)) != text_system.resolve_font(&font(family).bold())
}

/// `family` when it has a bold face, else the first alternate that has one,
/// else `family`.
fn with_bold_face(
    family: SharedString,
    alternates: &[&str],
    has_bold: impl Fn(&str) -> bool,
) -> SharedString {
    if has_bold(&family) {
        return family;
    }
    alternates
        .iter()
        .find(|alternate| has_bold(alternate))
        .map_or(family, |alternate| SharedString::from(*alternate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_system_font_when_it_resolves_to_itself() {
        assert_eq!(substitute(".SystemUIFont", Some(".SystemUIFont")), None);
    }

    #[test]
    fn names_the_installed_family_the_system_font_fell_back_to() {
        assert_eq!(
            substitute(".SystemUIFont", Some("Noto Sans")),
            Some(SharedString::from("Noto Sans"))
        );
    }

    #[test]
    fn keeps_the_system_font_when_nothing_resolves() {
        assert_eq!(substitute(".SystemUIFont", None), None);
    }

    #[test]
    fn keeps_a_family_with_a_bold_face() {
        let family = with_bold_face("Ubuntu".into(), &["Noto Sans"], |_| true);
        assert_eq!(family, "Ubuntu");
    }

    #[test]
    fn passes_over_a_family_without_a_bold_face() {
        let has_bold = |family: &str| family == "DejaVu Sans";
        let family = with_bold_face("Ubuntu".into(), &["Noto Sans", "DejaVu Sans"], has_bold);
        assert_eq!(family, "DejaVu Sans");
    }

    #[test]
    fn keeps_the_family_when_no_alternate_has_a_bold_face() {
        let family = with_bold_face("Ubuntu".into(), &["Noto Sans"], |_| false);
        assert_eq!(family, "Ubuntu");
    }
}
