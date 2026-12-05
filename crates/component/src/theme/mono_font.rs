//! Keeps the theme's default monospace family on a font the machine has.
//!
//! GPUI panics on the first line it lays out in a family it cannot find, and
//! `Font::fallbacks` does not help there: it is a cascade list for missing
//! glyphs, consulted only after the family itself has loaded. The theme's
//! platform default is a bare name, so a machine without that font would crash
//! on its first code block. This probe swaps the default for an installed
//! alternative before any text is laid out.
//!
//! Only the platform default is probed. A family the application or a theme
//! file chose explicitly is used as-is: it is usually embedded through
//! `add_fonts`, and Windows lists families under their localized names, so an
//! English name for a CJK font would look missing when it is not.

use gpui::{App, SharedString, font};
use gpui_base::TypographyTokens;
use std::sync::OnceLock;

/// Monospace families tried, in order, when the platform default is missing.
const MONO_FONT_ALTERNATES: &[&str] = if cfg!(target_os = "macos") {
    &["Monaco", "Courier New"]
} else if cfg!(target_os = "windows") {
    &["Cascadia Mono", "Courier New"]
} else {
    &["Noto Sans Mono", "Liberation Mono", "Ubuntu Mono"]
};

/// The virtual family GPUI resolves on every platform; the last resort when
/// neither the default nor an alternate is installed.
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

/// The monospace family the theme picks when none is configured.
pub(super) fn default_mono_font_family() -> SharedString {
    TypographyTokens::default().mono
}

/// Replaces the platform-default monospace family on the global theme with one
/// that is installed. A family chosen explicitly is left alone.
pub(super) fn resolve_default_mono_font(cx: &mut App) {
    if cx.global::<super::Theme>().mono_font_family != default_mono_font_family() {
        return;
    }
    let family = installed_default_mono_font_family(cx);
    cx.global_mut::<super::Theme>().mono_font_family = family;
}

/// The installed stand-in for the platform default, resolved once per process.
fn installed_default_mono_font_family(cx: &App) -> SharedString {
    static RESOLVED: OnceLock<SharedString> = OnceLock::new();
    RESOLVED
        .get_or_init(|| {
            let default = default_mono_font_family();
            let family = if no_fonts_installed(cx) {
                SYSTEM_UI_FONT.into()
            } else {
                first_installed(&default, MONO_FONT_ALTERNATES, |family| {
                    family_is_installed(cx, family)
                })
            };
            if family != default {
                tracing::warn!(
                    "Monospace font {default:?} is not installed, using {family:?} instead."
                );
            }
            family
        })
        .clone()
}

/// Whether `family` is installed, answered by resolving it — one lookup —
/// rather than by enumerating every font on the machine, which costs a
/// third of a second or more on a desktop with many system fonts and is
/// paid on the start-up path.
///
/// The answer compares resolutions rather than resolved names: `family`
/// is installed exactly when it and a family that cannot exist resolve to
/// different fonts, because a family that is not installed resolves to
/// the same fallback font the missing one does. Comparing names instead
/// would ask the stub text system of the headless tests for the family of
/// whatever font registered first, which is whichever family some earlier
/// code happened to resolve. The comparison is wrong for exactly one
/// family — the first of GPUI's fallback stack that resolves (Helvetica on
/// macOS, for instance), which is the missing family's resolution too —
/// and the probes only ask about the platform's monospace defaults, none
/// of which is a fallback-stack family.
///
/// Resolving panics where no font at all is installed (the web, before the
/// application adds its own), so the caller guards for that first.
pub(super) fn family_is_installed(cx: &App, family: &str) -> bool {
    let text_system = cx.text_system();
    let installed = text_system.resolve_font(&font(family));
    let missing = text_system.resolve_font(&font(MISSING_FONT_FAMILY));
    installed != missing
}

/// A family nothing installs, so what it resolves to is the text system's
/// fallback for a missing family.
const MISSING_FONT_FAMILY: &str = "gpui-kit-font-that-is-not-installed";

/// Whether the text system has no fonts at all: the web, before the
/// application adds its own, where resolving would panic and there is
/// nothing to pick anyway. Enumerating the families is cheap there (they
/// are the application's own embedded fonts); on the desktop it would be
/// the full system scan the probes exist to avoid, so it is never asked.
pub(super) fn no_fonts_installed(cx: &App) -> bool {
    cfg!(target_family = "wasm") && installed_font_names(cx).is_empty()
}

/// The families installed on the machine, listed once per process.
///
/// Enumerating fonts costs around a hundred milliseconds on macOS, so the
/// desktop probes resolve single families instead
/// ([`family_is_installed`]); this list is only read where the web
/// start-up needs to know whether any font exists at all.
pub(super) fn installed_font_names(cx: &App) -> &'static [String] {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| cx.text_system().all_font_names())
}

/// `default` when it is installed, else the first installed alternate, else
/// `.SystemUIFont`.
fn first_installed(
    default: &str,
    alternates: &[&str],
    is_installed: impl Fn(&str) -> bool,
) -> SharedString {
    std::iter::once(default)
        .chain(alternates.iter().copied())
        .find(|candidate| is_installed(candidate))
        .unwrap_or(SYSTEM_UI_FONT)
        .to_string()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn among<'a>(names: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |family| names.contains(&family)
    }

    /// The stub text system of the headless tests resolves every family to
    /// the same font, so nothing is distinguished from a missing one and
    /// the answer is false whatever registered first. Comparing resolved
    /// names here instead would make this true whenever the asked family
    /// was the first to register — the order dependence this probe's
    /// resolution comparison exists to avoid.
    #[gpui::test]
    fn nothing_is_installed_on_a_stub_text_system(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(!family_is_installed(cx, "Menlo"));
            assert!(!family_is_installed(cx, "Monaco"));
            assert!(!family_is_installed(cx, MISSING_FONT_FAMILY));
        });
    }

    /// Against the platform's real text system: every family the probes ask
    /// about answers by resolution exactly what enumerating the machine's
    /// fonts answered — the equivalence the probes were changed on — and a
    /// family that cannot exist falls back like the missing family does.
    ///
    /// The real system is borrowed without opening a window, as the
    /// wrap-width and shaping tests borrow theirs. Linux and Windows expose
    /// it through `current_platform` (Windows needs `false`; its headless
    /// platform carries no-op fonts), while macOS platform creation requires
    /// the main thread — the constraint `shaping_test_context` in gpui-base
    /// documents — so there the text system is constructed directly, the
    /// same `AppleTextSystem` `MacPlatform::new` builds.
    ///
    /// Not compiled under `gpui-fast`: component aliases only `gpui` to the
    /// fast engine there, whose `TestAppContext` takes the fast platform's
    /// text system and the pre platform's is another trait. The probe logic
    /// under test is engine-independent; the stub test above covers that
    /// build.
    #[cfg(all(
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(feature = "gpui-fast")
    ))]
    #[test]
    fn real_families_answer_through_their_resolutions() {
        #[cfg(target_os = "macos")]
        let text_system = std::sync::Arc::new(gpui_apple::AppleTextSystem::new());
        #[cfg(not(target_os = "macos"))]
        let text_system = {
            #[cfg(target_os = "windows")]
            let headless = false;
            #[cfg(not(target_os = "windows"))]
            let headless = true;
            gpui_platform::current_platform(headless).text_system()
        };
        let cx =
            TestAppContext::build_with_text_system(gpui::TestDispatcher::new(0), None, text_system);
        cx.update(|cx| {
            let enumerated = cx.text_system().all_font_names();
            let default = default_mono_font_family();
            for candidate in
                std::iter::once(default.as_ref()).chain(MONO_FONT_ALTERNATES.iter().copied())
            {
                assert_eq!(
                    family_is_installed(cx, candidate),
                    enumerated.iter().any(|name| name.as_str() == candidate),
                    "{candidate:?} must answer by resolution as it did by enumeration"
                );
            }
            assert!(!family_is_installed(cx, MISSING_FONT_FAMILY));
            assert!(!family_is_installed(cx, "not-a-real-family"));
        });
    }

    #[test]
    fn keeps_the_default_when_it_is_installed() {
        assert_eq!(
            first_installed("Menlo", &["Monaco"], among(&["Monaco", "Menlo"])),
            SharedString::from("Menlo")
        );
    }

    #[test]
    fn falls_through_the_alternates_in_order() {
        assert_eq!(
            first_installed(
                "Menlo",
                &["Monaco", "Courier New"],
                among(&["Courier New", "Monaco"])
            ),
            SharedString::from("Monaco")
        );
    }

    #[test]
    fn falls_back_to_the_system_font_when_nothing_is_installed() {
        assert_eq!(
            first_installed("Menlo", &["Monaco"], among(&["Helvetica"])),
            SharedString::from(".SystemUIFont")
        );
    }
}
