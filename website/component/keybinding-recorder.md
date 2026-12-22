---
title: KeybindingRecorder
description: A field that records the next key combination the user presses.
---

# KeybindingRecorder

A focusable shortcut recorder for keymap settings. It shows the recorded shortcut with [`Kbd`](kbd), or a placeholder when unset, and captures the next key combination together with its modifiers and special keys.

A recorder holds a single `Keystroke`, not a multi-stroke sequence such as `cmd-k cmd-s`. While recording, every non-modifier key — including Tab — is captured. Escape, clicking the field again, or losing focus cancels.

## Import

```rust
use gpui_kit::component::keybinding_recorder::{
    KeybindingRecorder, KeybindingRecorderEvent, KeybindingRecorderState,
};
```

## Usage

### Basic Recorder

Create `KeybindingRecorderState` once with the view and subscribe to its events. The application owns the resulting shortcut and persists it:

```rust
use gpui_kit::component::keybinding_recorder::{
    KeybindingRecorder, KeybindingRecorderEvent, KeybindingRecorderState,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Keystroke, ParentElement as _, Render,
    Subscription, Window, div,
};

struct KeymapSettings {
    run: Entity<KeybindingRecorderState>,
    _subscriptions: Vec<Subscription>,
}

impl KeymapSettings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let run = cx.new(|cx| {
            KeybindingRecorderState::new(window, cx)
                .default_value(Keystroke::parse("ctrl-r").unwrap())
        });
        let _subscriptions = vec![cx.subscribe(&run, |this, _, event, cx| {
            let KeybindingRecorderEvent::Change(binding) = event;
            // Persist `binding` in the application keymap.
            println!("run shortcut changed: {binding:?}");
            cx.notify();
        })];
        Self { run, _subscriptions }
    }
}

impl Render for KeymapSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w_64().child(
            KeybindingRecorder::new(&self.run)
                .accessibility_label("Run")
                .placeholder("Unset"),
        )
    }
}
```

Clicking the field or pressing Enter/Space while it is focused starts recording. The next non-modifier keystroke replaces the shortcut and emits `KeybindingRecorderEvent::Change(Some(keystroke))`. Escape, blur, or clicking again cancels without changing the bound shortcut. The clear button emits `Change(None)`.

### Sizes and Disabled State

```rust
use gpui_kit::component::{Disableable as _, Sizable as _};

KeybindingRecorder::new(&state).with_size(Size::Small)
KeybindingRecorder::new(&state).with_size(Size::Large)
KeybindingRecorder::new(&state).disabled(true)
```

### Clear Button and Placeholder

```rust
KeybindingRecorder::new(&state)
    .placeholder("No shortcut")
    .cleanable(false)
```

`cleanable(true)` is the default and shows a clear button when a shortcut is bound and the recorder is enabled. Use `KeybindingRecorderState::set_value` to replace the shortcut without emitting a change event.

## API Reference

- [KeybindingRecorder]
- [KeybindingRecorderState]
- [KeybindingRecorderEvent]

### KeybindingRecorderState

- `new(window, cx)` - Create a recorder state with no shortcut bound.
- `default_value(keystroke)` - Set the initial shortcut without emitting a change event.
- `value()` - Return the bound shortcut, if any.
- `set_value(value, cx)` - Replace the shortcut without emitting a change event.
- `is_recording()` - Whether the recorder is waiting for the next shortcut.
- `clear(cx)` - Clear the shortcut and emit `Change(None)`.

### KeybindingRecorder

Implements `Sizable`, `Disableable`, `FocusableExt`, `Styled`, and `RenderOnce`:

- `placeholder(text)` - Text shown when no shortcut is bound.
- `accessibility_label(label)` - Accessible name for the control.
- `accessibility_id(id)` - Author-provided identifier for accessibility clients.
- `cleanable(bool)` - Show the clear button when bound (default `true`).

[KeybindingRecorder]: https://docs.rs/gpui-component/latest/gpui_component/keybinding_recorder/struct.KeybindingRecorder.html
[KeybindingRecorderState]: https://docs.rs/gpui-component/latest/gpui_component/keybinding_recorder/struct.KeybindingRecorderState.html
[KeybindingRecorderEvent]: https://docs.rs/gpui-component/latest/gpui_component/keybinding_recorder/enum.KeybindingRecorderEvent.html
