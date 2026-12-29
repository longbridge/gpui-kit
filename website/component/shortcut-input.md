---
title: ShortcutInput
description: An input that records a keyboard shortcut, for the keymap page of an app's settings.
---

# ShortcutInput

A shortcut input records a keyboard shortcut: the row of a settings page where the user presses the keys for "New Tab". While it is focused, the next key pressed with its modifiers becomes its value. It shows the shortcut as menus do: `⌃⇧T` on macOS, `Ctrl+Shift+T` elsewhere.

While it has the focus every key belongs to the input, so the app's key bindings do not run.

## Import

```rust
use gpui_kit::component::shortcut_input::{ShortcutInput, ShortcutInputEvent, ShortcutInputState};
```

## Usage

### Basic Shortcut Input

Create the state once with the view, and save the shortcut when it changes:

```rust
use gpui_kit::component::shortcut_input::{ShortcutInput, ShortcutInputEvent, ShortcutInputState};
use gpui_kit::*;

struct KeymapSettings {
    new_tab: Entity<ShortcutInputState>,
    _subscription: Subscription,
}

impl KeymapSettings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let new_tab = cx.new(|cx| {
            ShortcutInputState::new(window, cx)
                .default_value(Keystroke::parse("ctrl-shift-t").unwrap())
        });
        let _subscription = cx.subscribe(&new_tab, |_, _, event, cx| {
            let ShortcutInputEvent::Change(shortcut) = event;
            let os = cx.platform_info().os;
            match shortcut {
                Some(shortcut) => println!("New Tab: {}", shortcut.unparse(os)),
                None => println!("New Tab has no shortcut"),
            }
        });

        Self { new_tab, _subscription }
    }
}

impl Render for KeymapSettings {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ShortcutInput::new(&self.new_tab)
            .accessibility_label("New Tab")
            .placeholder("Record shortcut")
            .w(px(180.))
    }
}
```

The value is a GPUI `Keystroke`. `unparse` writes it as text to save, `Keystroke::parse_with_os` reads that text back, and `KeyBinding::load` binds it to an action.

### Set the Shortcut

`set_value` does not emit `Change`:

```rust
state.update(cx, |state, cx| {
    state.set_value(Keystroke::parse("cmd-k").unwrap(), window, cx);
    // No shortcut
    state.set_value(None, window, cx);
});
```

### Sizes

```rust
ShortcutInput::new(&state).small()
ShortcutInput::new(&state) // Medium
ShortcutInput::new(&state).large()
```

### Disabled

A disabled input takes no focus and records nothing:

```rust
ShortcutInput::new(&state).disabled(true)
```

## Recording

A click or Tab focuses the input. While it has the focus:

| The user presses                                                 | The shortcut                                                    |
| ---------------------------------------------------------------- | --------------------------------------------------------------- |
| A key with or without modifiers (`Ctrl+Shift+T`, `F11`, `Cmd+K`) | Becomes the value, and `Change` reports it if it is another one |
| A modifier alone (Shift, Control)                                | Nothing changes: the input waits for a key                      |
| Backspace or Delete alone                                        | Is cleared: `Change` reports `None`                             |
| Escape alone                                                     | Stays: the input loses the focus and stops recording            |
| Tab or Shift+Tab                                                 | Stays: the focus moves, as from any control                     |

A held key repeats nothing. A press elsewhere takes the focus away and stops the recording.

The input holds one shortcut, not a sequence such as `cmd-k cmd-s`. The keystroke is the one GPUI matches key bindings against, so on some platforms Shift+1 is recorded as `!`.

Keys the operating system keeps for itself, such as Command+Tab or Ctrl+Alt+Delete, never reach the app and cannot be recorded.

## Accessibility

Screen readers find a button named by `accessibility_label`, with the shortcut as its value. Name the command the shortcut runs, such as "New Tab".

## API Reference

- [ShortcutInput]
- [ShortcutInputState]
- [ShortcutInputEvent]

[ShortcutInput]: https://docs.rs/gpui-component/latest/gpui_component/shortcut_input/struct.ShortcutInput.html
[ShortcutInputState]: https://docs.rs/gpui-component/latest/gpui_component/shortcut_input/struct.ShortcutInputState.html
[ShortcutInputEvent]: https://docs.rs/gpui-component/latest/gpui_component/shortcut_input/enum.ShortcutInputEvent.html
