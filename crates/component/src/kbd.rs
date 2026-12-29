use gpui::{
    Action, FocusHandle, Half, InteractiveElement as _, IntoElement, KeyBinding, KeyContext,
    KeybindingKeystroke, Keystroke, OperatingSystem, ParentElement as _, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _, relative,
};

use gpui_base::TestTextExt as _;

use crate::{ActiveTheme, StyledExt};

/// A tag for displaying keyboard keybindings.
#[derive(IntoElement, Clone, Debug)]
pub struct Kbd {
    style: StyleRefinement,
    /// The keystrokes this tag shows, more than one for a chord; empty for a
    /// [`Kbd::label`].
    keystrokes: Vec<Keystroke>,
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
        Self::from_keystrokes(vec![stroke])
    }

    fn from_keystrokes(keystrokes: Vec<Keystroke>) -> Self {
        Self {
            style: StyleRefinement::default(),
            keystrokes,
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
            ..Self::from_keystrokes(Vec::new())
        }
    }

    /// The keystrokes this tag shows, more than one for a chord; empty for a
    /// [`Kbd::label`].
    pub(crate) fn keystrokes(&self) -> &[Keystroke] {
        &self.keystrokes
    }

    /// The text this tag shows: its label, or its keystrokes formatted for the
    /// given runtime operating system and separated by a space.
    fn text(&self, os: OperatingSystem) -> SharedString {
        if let Some(label) = &self.label {
            return label.clone();
        }

        self.keystrokes
            .iter()
            .map(|keystroke| Self::format_for_os(keystroke, os))
            .collect::<Vec<_>>()
            .join(" ")
            .into()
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

    /// Show every keystroke of the binding: the first one of a chord alone only
    /// starts the sequence, so it would name the wrong shortcut.
    fn from_binding(binding: &KeyBinding) -> Option<Self> {
        let keystrokes = binding
            .keystrokes()
            .iter()
            .map(Self::bound_keystroke)
            .collect::<Vec<_>>();
        (!keystrokes.is_empty()).then(|| Self::from_keystrokes(keystrokes))
    }

    /// The keystroke as it was bound. On Windows its inner keystroke is what
    /// the keyboard reports instead: `alt-+` for `alt-shift-=`.
    fn bound_keystroke(key: &KeybindingKeystroke) -> Keystroke {
        Keystroke {
            modifiers: *key.modifiers(),
            key: key.key().into(),
            key_char: None,
        }
    }

    /// Return the Platform specific keybinding string by KeyStroke using the
    /// compile-time target OS.
    ///
    /// macOS: https://support.apple.com/en-us/HT201236
    /// Windows: https://support.microsoft.com/en-us/windows/keyboard-shortcuts-in-windows-dcc61a57-8ff0-cffe-9796-cb9706c75eec
    pub fn format(key: &Keystroke) -> String {
        let os = if cfg!(target_os = "macos") {
            OperatingSystem::Mac
        } else if cfg!(target_os = "windows") {
            OperatingSystem::Windows
        } else {
            OperatingSystem::Linux
        };
        Self::format_for_os(key, os)
    }

    /// Return the OS-specific keybinding string for `key` using the runtime
    /// [`OperatingSystem`] (e.g. `cx.platform_info().os`).
    ///
    /// macOS/iOS: https://support.apple.com/en-us/HT201236
    /// Windows/Linux: https://support.microsoft.com/en-us/windows/keyboard-shortcuts-in-windows-dcc61a57-8ff0-cffe-9796-cb9706c75eec
    pub(crate) fn format_for_os(key: &Keystroke, os: OperatingSystem) -> String {
        let is_apple = matches!(os, OperatingSystem::Mac | OperatingSystem::Ios);
        let separator = if is_apple { "" } else { "+" };

        let mut parts = vec![];

        // `fn` is a modifier like the others. macOS writes it as the word
        // printed on the key rather than a glyph, and GPUI spells it first in
        // `Keystroke::unparse`, so it leads here too.
        if key.modifiers.function {
            parts.push(if is_apple { "fn" } else { "Fn" });
        }

        // The key map order in macOS is: ⌃⌥⇧⌘
        // And in Windows is: Ctrl+Alt+Shift+Win

        if key.modifiers.control {
            parts.push(if is_apple { "⌃" } else { "Ctrl" });
        }

        if key.modifiers.alt {
            parts.push(if is_apple { "⌥" } else { "Alt" });
        }

        if key.modifiers.shift {
            parts.push(if is_apple { "⇧" } else { "Shift" });
        }

        if key.modifiers.platform {
            parts.push(if is_apple { "⌘" } else { "Win" });
        }

        let mut keys = String::new();
        let key_str = key.key.as_str();
        match key_str {
            "ctrl" => keys.push_str(if is_apple { "⌃" } else { "Ctrl" }),
            "alt" => keys.push_str(if is_apple { "⌥" } else { "Alt" }),
            "shift" => keys.push_str(if is_apple { "⇧" } else { "Shift" }),
            "cmd" => keys.push_str(if is_apple { "⌘" } else { "Win" }),
            "space" => keys.push_str("Space"),
            "backspace" => keys.push_str(if is_apple { "⌫" } else { "Backspace" }),
            "delete" => keys.push_str(if is_apple { "⌦" } else { "Delete" }),
            "escape" => keys.push_str(if is_apple { "⎋" } else { "Esc" }),
            "enter" => keys.push_str(if is_apple { "⏎" } else { "Enter" }),
            "pagedown" => keys.push_str("Page Down"),
            "pageup" => keys.push_str("Page Up"),
            "left" => keys.push_str(if is_apple { "←" } else { "Left" }),
            "right" => keys.push_str(if is_apple { "→" } else { "Right" }),
            "up" => keys.push_str(if is_apple { "↑" } else { "Up" }),
            "down" => keys.push_str(if is_apple { "↓" } else { "Down" }),
            _ => {
                if key_str.len() == 1 {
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
                        keys.push_str(key_str);
                    }
                }
            }
        }

        parts.push(&keys);
        parts.join(separator)
    }
}

impl Styled for Kbd {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Kbd {
    fn render(self, _: &mut gpui::Window, cx: &mut gpui::App) -> impl gpui::IntoElement {
        let os = cx.platform_info().os;
        let text = self.text(os);
        if !self.appearance {
            return text.into_any_element();
        }

        div()
            // Lets a test ask whether a given shortcut hint was painted this
            // frame; a no-op outside test-support builds.
            .debug_selector(|| match &self.label {
                Some(label) => format!("kbd:{label}"),
                None => {
                    let keystrokes = self.keystrokes.iter().map(|key| key.unparse(os));
                    format!("kbd:{}", keystrokes.collect::<Vec<_>>().join(" "))
                }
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
    #[test]
    fn forward_delete_has_its_own_keycap() {
        use super::{Kbd, Keystroke, OperatingSystem};
        for os in [OperatingSystem::Mac, OperatingSystem::Ios] {
            let key = |name| Kbd::format_for_os(&Keystroke::parse(name).unwrap(), os);
            assert_eq!(key("delete"), "⌦");
            assert_eq!(key("backspace"), "⌫");
            assert_eq!(key("shift-delete"), "⇧⌦");
        }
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
                "⇧⌦"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("cmd-ctrl-shift-a").unwrap()),
                "⌃⇧⌘A"
            );
            assert_eq!(
                Kbd::format(&Keystroke::parse("cmd-ctrl-shift-alt-a").unwrap()),
                "⌃⌥⇧⌘A"
            );
            assert_eq!(Kbd::format(&Keystroke::parse("fn-a").unwrap()), "fnA");
            assert_eq!(Kbd::format(&Keystroke::parse("fn-ctrl-a").unwrap()), "fn⌃A");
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
            assert_eq!(Kbd::format(&Keystroke::parse("fn-a").unwrap()), "Fn+A");
            assert_eq!(
                Kbd::format(&Keystroke::parse("fn-ctrl-a").unwrap()),
                "Fn+Ctrl+A"
            );
        }
    }

    #[test]
    fn test_format_for_os() {
        use super::Kbd;
        use gpui::{Keystroke, OperatingSystem};

        assert_eq!(
            Kbd::format_for_os(
                &Keystroke::parse_with_os("secondary-o", OperatingSystem::Mac).unwrap(),
                OperatingSystem::Mac
            ),
            "⌘O"
        );
        assert_eq!(
            Kbd::format_for_os(
                &Keystroke::parse_with_os("secondary-shift-e", OperatingSystem::Mac).unwrap(),
                OperatingSystem::Mac
            ),
            "⇧⌘E"
        );

        for apple in [OperatingSystem::Mac, OperatingSystem::Ios] {
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-a").unwrap(), apple),
                "⌘A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd--").unwrap(), apple),
                "⌘-"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-+").unwrap(), apple),
                "⌘+"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-enter").unwrap(), apple),
                "⌘⏎"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-f12").unwrap(), apple),
                "⌘F12"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("shift-pagedown").unwrap(), apple),
                "⇧Page Down"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("shift-pageup").unwrap(), apple),
                "⇧Page Up"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("shift-space").unwrap(), apple),
                "⇧Space"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-ctrl-a").unwrap(), apple),
                "⌃⌘A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-alt-backspace").unwrap(), apple),
                "⌥⌘⌫"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("shift-delete").unwrap(), apple),
                "⇧⌦"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-ctrl-shift-a").unwrap(), apple),
                "⌃⇧⌘A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("cmd-ctrl-shift-alt-a").unwrap(), apple),
                "⌃⌥⇧⌘A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("fn-a").unwrap(), apple),
                "fnA"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("fn-ctrl-a").unwrap(), apple),
                "fn⌃A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("escape").unwrap(), apple),
                "⎋"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("left").unwrap(), apple),
                "←"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("right").unwrap(), apple),
                "→"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("up").unwrap(), apple),
                "↑"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("down").unwrap(), apple),
                "↓"
            );
        }

        for non_apple in [OperatingSystem::Windows, OperatingSystem::Linux] {
            assert_eq!(
                Kbd::format_for_os(
                    &Keystroke::parse_with_os("secondary-o", non_apple).unwrap(),
                    non_apple
                ),
                "Ctrl+O"
            );
            assert_eq!(
                Kbd::format_for_os(
                    &Keystroke::parse_with_os("secondary-shift-e", non_apple).unwrap(),
                    non_apple
                ),
                "Ctrl+Shift+E"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("a").unwrap(), non_apple),
                "A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("ctrl-a").unwrap(), non_apple),
                "Ctrl+A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("shift-space").unwrap(), non_apple),
                "Shift+Space"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("ctrl-alt-a").unwrap(), non_apple),
                "Ctrl+Alt+A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("ctrl-alt-shift-a").unwrap(), non_apple),
                "Ctrl+Alt+Shift+A"
            );
            assert_eq!(
                Kbd::format_for_os(
                    &Keystroke::parse("ctrl-alt-shift-win-a").unwrap(),
                    non_apple
                ),
                "Ctrl+Alt+Shift+Win+A"
            );
            assert_eq!(
                Kbd::format_for_os(
                    &Keystroke::parse("ctrl-shift-backspace").unwrap(),
                    non_apple
                ),
                "Ctrl+Shift+Backspace"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("alt-delete").unwrap(), non_apple),
                "Alt+Delete"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("alt-tab").unwrap(), non_apple),
                "Alt+Tab"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("fn-a").unwrap(), non_apple),
                "Fn+A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("fn-ctrl-a").unwrap(), non_apple),
                "Fn+Ctrl+A"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("escape").unwrap(), non_apple),
                "Esc"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("enter").unwrap(), non_apple),
                "Enter"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("left").unwrap(), non_apple),
                "Left"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("right").unwrap(), non_apple),
                "Right"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("up").unwrap(), non_apple),
                "Up"
            );
            assert_eq!(
                Kbd::format_for_os(&Keystroke::parse("down").unwrap(), non_apple),
                "Down"
            );
        }
    }

    #[test]
    fn label_shows_its_text_as_given() {
        use super::Kbd;
        use gpui::{Keystroke, OperatingSystem};

        for label in ["Esc", "⌘1–9", "↑↓", "Enter / Tab", "cmd-a"] {
            assert_eq!(Kbd::label(label).text(OperatingSystem::Mac).as_ref(), label);
            assert_eq!(
                Kbd::label(label).text(OperatingSystem::Windows).as_ref(),
                label
            );
        }
        let stroke = Keystroke::parse("cmd-a").unwrap();
        assert_eq!(
            Kbd::new(stroke.clone()).text(OperatingSystem::Mac).as_ref(),
            "⌘A"
        );
        assert_eq!(
            Kbd::new(stroke).text(OperatingSystem::Windows).as_ref(),
            "Win+A"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_bound_keystroke() {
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
        assert_eq!(Kbd::format(&Kbd::bound_keystroke(&key)), "Alt+Shift+=");
    }

    #[test]
    fn binding_shows_every_keystroke_of_a_chord() {
        use super::Kbd;
        use gpui::{KeyBinding, NoAction, OperatingSystem};

        let text = |keys: &'static str, os| {
            Kbd::from_binding(&KeyBinding::new(keys, NoAction, None))
                .unwrap()
                .text(os)
        };

        assert_eq!(text("ctrl-a", OperatingSystem::Mac), "⌃A");
        assert_eq!(text("ctrl-a", OperatingSystem::Linux), "Ctrl+A");
        assert_eq!(text("ctrl-k v", OperatingSystem::Mac), "⌃K V");
        assert_eq!(text("ctrl-k v", OperatingSystem::Windows), "Ctrl+K V");
        assert_eq!(
            text("ctrl-k ctrl-shift-s", OperatingSystem::Linux),
            "Ctrl+K Ctrl+Shift+S"
        );
    }
}
