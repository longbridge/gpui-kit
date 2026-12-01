use std::borrow::Cow;

use gpui::{
    Action, FocusHandle, Half, InteractiveElement as _, IntoElement, KeyBinding, KeyContext,
    KeybindingKeystroke, Keystroke, ParentElement as _, RenderOnce, SharedString, StyleRefinement,
    Styled, Window, div, prelude::FluentBuilder as _, relative,
};
use rust_i18n::t;

use gpui_base::TestTextExt as _;

use crate::{ActiveTheme, StyledExt};

/// A tag for displaying keyboard keybindings.
#[derive(IntoElement, Clone, Debug)]
pub struct Kbd {
    style: StyleRefinement,
    stroke: Keystroke,
    label: Option<SharedString>,
    appearance: bool,
    outline: bool,
}

impl From<Keystroke> for Kbd {
    fn from(stroke: Keystroke) -> Self {
        Self::new(stroke)
    }
}

impl Kbd {
    /// Create a new Kbd element with the given [`Keystroke`].
    pub fn new(stroke: Keystroke) -> Self {
        Self {
            style: StyleRefinement::default(),
            stroke,
            label: None,
            appearance: true,
            outline: false,
        }
    }

    /// Create a new Kbd element that shows `label` as it is, for a hint that
    /// is not one keystroke: `Esc`, `⌘1–9`, `↑↓`, `Enter / Tab`.
    pub fn label(label: impl Into<SharedString>) -> Self {
        Self {
            label: Some(label.into()),
            ..Self::new(Keystroke::default())
        }
    }

    /// The keystroke this tag shows; empty for a [`Kbd::label`].
    pub(crate) fn keystroke(&self) -> &Keystroke {
        &self.stroke
    }

    /// The text this tag shows: its label, or its keystroke formatted for the
    /// platform.
    fn text(&self) -> SharedString {
        match &self.label {
            Some(label) => label.clone(),
            None => Self::format(&self.stroke).into(),
        }
    }

    /// Set the appearance of the keybinding, default is `true`.
    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }

    /// Use outline style for the keybinding, default is `false`.
    pub fn outline(mut self) -> Self {
        self.outline = true;
        self
    }

    /// Return the first keybinding for the given action and context.
    pub fn binding_for_action(
        action: &dyn Action,
        context: Option<&str>,
        window: &Window,
    ) -> Option<Self> {
        let key_context = context.and_then(|context| KeyContext::parse(context).ok());
        let binding = match key_context {
            Some(context) => {
                window.highest_precedence_binding_for_action_in_context(action, context)
            }
            None => window.highest_precedence_binding_for_action(action),
        }?;

        Self::from_binding(&binding)
    }

    /// Return the first keybinding for the given action and focus handle.
    ///
    /// GPUI resolves the handle in the previously rendered frame, so this
    /// finds nothing for a handle whose element is drawn for the first time
    /// in the current frame.
    pub fn binding_for_action_in(
        action: &dyn Action,
        focus_handle: &FocusHandle,
        window: &Window,
    ) -> Option<Self> {
        let binding = window.highest_precedence_binding_for_action_in(action, focus_handle)?;
        Self::from_binding(&binding)
    }

    /// Return the first keybinding for the given action that was registered
    /// without a key context, so it applies wherever focus is.
    pub fn global_binding_for_action(action: &dyn Action, window: &Window) -> Option<Self> {
        let binding = window
            .highest_precedence_binding_for_action_in_context(action, KeyContext::default())?;
        Self::from_binding(&binding)
    }

    fn from_binding(binding: &KeyBinding) -> Option<Self> {
        binding
            .keystrokes()
            .first()
            .map(Self::from_keybinding_keystroke)
    }

    /// Show a keystroke as it was bound. On Windows its inner keystroke is
    /// what the keyboard reports instead: `alt-+` for `alt-shift-=`.
    fn from_keybinding_keystroke(key: &KeybindingKeystroke) -> Self {
        Self::new(Keystroke {
            modifiers: *key.modifiers(),
            key: key.key().into(),
            key_char: None,
        })
    }

    /// Return the Platform specific keybinding string by KeyStroke
    ///
    /// macOS: https://support.apple.com/en-us/HT201236
    /// Windows: https://support.microsoft.com/en-us/windows/keyboard-shortcuts-in-windows-dcc61a57-8ff0-cffe-9796-cb9706c75eec
    pub fn format(key: &Keystroke) -> String {
        Self::format_in(key, &rust_i18n::locale())
    }

    /// [`Kbd::format`] with the key names of `locale`.
    fn format_in(key: &Keystroke, locale: &str) -> String {
        #[cfg(target_os = "macos")]
        const SEPARATOR: &str = "";
        #[cfg(not(target_os = "macos"))]
        const SEPARATOR: &str = "+";

        let mut parts: Vec<Cow<'static, str>> = vec![];

        // The key map order in macOS is: ⌃⌥⇧⌘
        // And in Windows is: Ctrl+Alt+Shift+Win

        if key.modifiers.control {
            #[cfg(target_os = "macos")]
            parts.push("⌃".into());

            #[cfg(not(target_os = "macos"))]
            parts.push(key_name("ctrl", locale).unwrap_or_default());
        }

        if key.modifiers.alt {
            #[cfg(target_os = "macos")]
            parts.push("⌥".into());

            #[cfg(not(target_os = "macos"))]
            parts.push(key_name("alt", locale).unwrap_or_default());
        }

        if key.modifiers.shift {
            #[cfg(target_os = "macos")]
            parts.push("⇧".into());

            #[cfg(not(target_os = "macos"))]
            parts.push(key_name("shift", locale).unwrap_or_default());
        }

        if key.modifiers.platform {
            #[cfg(target_os = "macos")]
            parts.push("⌘".into());

            #[cfg(not(target_os = "macos"))]
            parts.push(key_name("cmd", locale).unwrap_or_default());
        }

        let mut keys = String::new();
        let key_str = key.key.as_str();
        match key_str {
            #[cfg(target_os = "macos")]
            "ctrl" => keys.push('⌃'),
            #[cfg(target_os = "macos")]
            "alt" => keys.push('⌥'),
            #[cfg(target_os = "macos")]
            "shift" => keys.push('⇧'),
            #[cfg(target_os = "macos")]
            "cmd" => keys.push('⌘'),
            #[cfg(target_os = "macos")]
            "space" => keys.push_str("Space"),
            #[cfg(target_os = "macos")]
            "backspace" => keys.push('⌫'),
            #[cfg(target_os = "macos")]
            "delete" => keys.push('⌫'),
            #[cfg(target_os = "macos")]
            "escape" => keys.push('⎋'),
            #[cfg(target_os = "macos")]
            "enter" => keys.push('⏎'),
            #[cfg(target_os = "macos")]
            "pagedown" => keys.push_str("Page Down"),
            #[cfg(target_os = "macos")]
            "pageup" => keys.push_str("Page Up"),
            #[cfg(target_os = "macos")]
            "left" => keys.push('←'),
            #[cfg(target_os = "macos")]
            "right" => keys.push('→'),
            #[cfg(target_os = "macos")]
            "up" => keys.push('↑'),
            #[cfg(target_os = "macos")]
            "down" => keys.push('↓'),
            _ => {
                if let Some(name) = key_name(key_str, locale) {
                    keys.push_str(&name);
                } else if key_str.len() == 1 {
                    keys.push_str(&key_str.to_uppercase());
                } else {
                    let mut chars = key_str.chars();
                    if let Some(first_char) = chars.next() {
                        keys.push_str(&format!(
                            "{}{}",
                            first_char.to_uppercase(),
                            chars.collect::<String>()
                        ));
                    } else {
                        keys.push_str(&key_str);
                    }
                }
            }
        }

        parts.push(Cow::Owned(keys));
        parts.join(SEPARATOR)
    }
}

/// The name of a key that Windows and Linux spell out, in `locale` (`Kbd.*` in
/// `locales/ui.yml`, English fallback). `None` for any other key.
///
/// macOS draws symbols for these keys and does not reach here for them, except
/// "pagedown" and "pageup", which it matches first and keeps in English.
fn key_name(key: &str, locale: &str) -> Option<Cow<'static, str>> {
    Some(match key {
        "ctrl" => t!("Kbd.Ctrl", locale = locale),
        "alt" => t!("Kbd.Alt", locale = locale),
        "shift" => t!("Kbd.Shift", locale = locale),
        "cmd" => t!("Kbd.Win", locale = locale),
        "backspace" => t!("Kbd.Backspace", locale = locale),
        "delete" => t!("Kbd.Delete", locale = locale),
        "escape" => t!("Kbd.Esc", locale = locale),
        "enter" => t!("Kbd.Enter", locale = locale),
        "pagedown" => t!("Kbd.PageDown", locale = locale),
        "pageup" => t!("Kbd.PageUp", locale = locale),
        "left" => t!("Kbd.Left", locale = locale),
        "right" => t!("Kbd.Right", locale = locale),
        "up" => t!("Kbd.Up", locale = locale),
        "down" => t!("Kbd.Down", locale = locale),
        _ => return None,
    })
}

impl Styled for Kbd {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Kbd {
    fn render(self, _: &mut gpui::Window, cx: &mut gpui::App) -> impl gpui::IntoElement {
        let text = self.text();
        if !self.appearance {
            return text.into_any_element();
        }

        div()
            // Lets a test ask whether a given shortcut hint was painted this
            // frame; a no-op outside test-support builds.
            .debug_selector(|| match &self.label {
                Some(label) => format!("kbd:{label}"),
                None => format!("kbd:{}", self.stroke.unparse(cx.platform_info().os)),
            })
            .text_color(cx.theme().muted_foreground)
            .bg(cx.theme().tokens.muted)
            .when(self.outline, |this| {
                this.border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().tokens.background)
            })
            .py_0p5()
            .px_1()
            .min_w_5()
            .text_center()
            .rounded(cx.theme().radius.half())
            .line_height(relative(1.))
            .text_xs()
            .whitespace_normal()
            .flex_shrink_0()
            .refine_style(&self.style)
            .child(text.clone())
            .test_text(text)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::key_name;

    #[test]
    fn key_name_english_labels() {
        assert_eq!(key_name("ctrl", "en").as_deref(), Some("Ctrl"));
        assert_eq!(key_name("delete", "en").as_deref(), Some("Delete"));
        assert_eq!(key_name("pagedown", "en").as_deref(), Some("Page Down"));
        assert_eq!(key_name("left", "en").as_deref(), Some("Left"));
        assert_eq!(key_name("p", "en"), None);
    }

    #[test]
    fn key_name_follows_the_locale() {
        assert_eq!(key_name("shift", "it").as_deref(), Some("Maiusc"));
        assert_eq!(key_name("delete", "it").as_deref(), Some("Canc"));
        // A name the locale does not translate falls back to English.
        assert_eq!(key_name("ctrl", "it").as_deref(), Some("Ctrl"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn format_in_another_locale() {
        use super::Kbd;
        use gpui::Keystroke;

        let key = Keystroke::parse("ctrl-shift-delete").unwrap();
        assert_eq!(Kbd::format_in(&key, "en"), "Ctrl+Shift+Delete");
        assert_eq!(Kbd::format_in(&key, "it"), "Ctrl+Maiusc+Canc");
    }

    #[test]
    fn test_format() {
        use super::Kbd;
        use gpui::Keystroke;

        if cfg!(target_os = "macos") {
            assert_eq!(Kbd::format(&Keystroke::parse("cmd-a").unwrap()), "⌘A");
            assert_eq!(Kbd::format(&Keystroke::parse("cmd--").unwrap()), "⌘-");
            assert_eq!(Kbd::format(&Keystroke::parse("cmd-+").unwrap()), "⌘+");
            assert_eq!(Kbd::format(&Keystroke::parse("cmd-enter").unwrap()), "⌘⏎");
            assert_eq!(Kbd::format(&Keystroke::parse("cmd-f12").unwrap()), "⌘F12");
            assert_eq!(
                Kbd::format(&Keystroke::parse("shift-pagedown").unwrap()),
                "⇧Page Down"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("shift-pageup").unwrap()),
                "⇧Page Up"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("shift-space").unwrap()),
                "⇧Space"
            );
            assert_eq!(Kbd::format(&Keystroke::parse("cmd-ctrl-a").unwrap()), "⌃⌘A");
            assert_eq!(
                Kbd::format(&Keystroke::parse("cmd-alt-backspace").unwrap()),
                "⌥⌘⌫"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("shift-delete").unwrap()),
                "⇧⌫"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("cmd-ctrl-shift-a").unwrap()),
                "⌃⇧⌘A"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("cmd-ctrl-shift-alt-a").unwrap()),
                "⌃⌥⇧⌘A"
            );
        } else {
            assert_eq!(Kbd::format(&Keystroke::parse("a").unwrap()), "A");
            assert_eq!(Kbd::format(&Keystroke::parse("ctrl-a").unwrap()), "Ctrl+A");
            assert_eq!(
                Kbd::format(&Keystroke::parse("shift-space").unwrap()),
                "Shift+Space"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("ctrl-alt-a").unwrap()),
                "Ctrl+Alt+A"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("ctrl-alt-shift-a").unwrap()),
                "Ctrl+Alt+Shift+A"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("ctrl-alt-shift-win-a").unwrap()),
                "Ctrl+Alt+Shift+Win+A"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("ctrl-shift-backspace").unwrap()),
                "Ctrl+Shift+Backspace"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("alt-delete").unwrap()),
                "Alt+Delete"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("alt-tab").unwrap()),
                "Alt+Tab"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("ctrl-shift-p").unwrap()),
                "Ctrl+Shift+P"
            );
            assert_eq!(Kbd::format(&Keystroke::parse("delete").unwrap()), "Delete");
            assert_eq!(
                Kbd::format(&Keystroke::parse("pagedown").unwrap()),
                "Page Down"
            );
            assert_eq!(Kbd::format(&Keystroke::parse("left").unwrap()), "Left");
        }
    }

    #[test]
    fn label_shows_its_text_as_given() {
        use super::Kbd;
        use gpui::Keystroke;

        for label in ["Esc", "⌘1–9", "↑↓", "Enter / Tab", "cmd-a"] {
            assert_eq!(Kbd::label(label).text().as_ref(), label);
        }
        assert_eq!(
            Kbd::new(Keystroke::parse("cmd-a").unwrap()).text().as_ref(),
            Kbd::format(&Keystroke::parse("cmd-a").unwrap())
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_from_keybinding_keystroke() {
        use super::Kbd;
        use gpui::{KeybindingKeystroke, Keystroke, Modifiers};

        // What the Windows keyboard mapper makes of `alt-shift-=`.
        let key = KeybindingKeystroke::new(
            Keystroke::parse("alt-+").unwrap(),
            Modifiers {
                alt: true,
                shift: true,
                ..Default::default()
            },
            "=".into(),
        );
        assert_eq!(
            Kbd::format(Kbd::from_keybinding_keystroke(&key).keystroke()),
            "Alt+Shift+="
        );
    }
}
