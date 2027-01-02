---
title: Input
description: Text input component with validation, masking, and various features.
---

# Input

For multiple addons, shared frames, and textarea toolbars, see [Input Group](./input-group.md).

A single-line text input with validation, masking, prefix/suffix elements, and
different visual states. Use [Textarea](./textarea.md) for ordinary multi-line
text and [Editor](./editor.md) for source code.

## Import

```rust
use gpui_kit::component::input::{Input, InputState};
```

## Usage

### Basic Input

```rust
let input = cx.new(|cx| InputState::new(window, cx));

Input::new(&input)
```

### With Placeholder

```rust
let input = cx.new(|cx|
    InputState::new(window, cx)
        .placeholder("Enter your name...")
);

Input::new(&input)
```

### With Default Value

```rust
let input = cx.new(|cx|
    InputState::new(window, cx)
        .default_value("John Doe")
);

Input::new(&input)
```

### Cleanable Input

```rust
Input::new(&input)
    .cleanable(true) // Show clear button when input has value
```

### With Prefix and Suffix

```rust
use gpui_kit::component::{Icon, IconName};

// With prefix icon
Input::new(&input)
    .prefix(Icon::new(IconName::Search).small())

// With suffix button
Input::new(&input)
    .suffix(
        Button::new("info")
            .ghost()
            .icon(IconName::Info)
            .xsmall()
    )

// With both
Input::new(&input)
    .prefix(Icon::new(IconName::Search).small())
    .suffix(Button::new("btn").ghost().icon(IconName::Info).xsmall())
```

### Password Input (Masked)

```rust
let input = cx.new(|cx|
    InputState::new(window, cx)
        .masked(true)
        .default_value("password123")
);

Input::new(&input)
    .content_type(InputContentType::Password)
    .mask_toggle() // Shows toggle button to reveal password
```

While the value is masked, the input keeps it out of the clipboard and out of
the selection: Copy and Cut do nothing (and are disabled in the context menu),
a word-wise delete takes everything before the caret, and a double click
selects the whole value instead of one word. Paste and Select All keep working,
and revealing the value with `mask_toggle` restores all of them.

### Input Sizes

```rust
Input::new(&input).large()
Input::new(&input) // medium (default)
Input::new(&input).small()
```

### Disabled Input

```rust
Input::new(&input).disabled(true)
```

### Read-only Input

Unlike `disabled`, a read-only input keeps the normal appearance and still can
be focused, selected and copied, it only rejects the changes made by the user
and shows no caret.

```rust
Input::new(&input).readonly(true)
```

### Clean on ESC

```rust
let input = cx.new(|cx|
    InputState::new(window, cx)
        .clean_on_escape() // Clear input when ESC is pressed
);

Input::new(&input)
```

### Input Validation

```rust
// Validate float numbers
let input = cx.new(|cx|
    InputState::new(window, cx)
        .validate(|s, _| s.parse::<f32>().is_ok())
);

// Regex pattern validation
let input = cx.new(|cx|
    InputState::new(window, cx)
        .pattern(regex::Regex::new(r"^[a-zA-Z0-9]*$").unwrap())
);
```

### Input Masking

Use `9` for an ASCII digit, `A` for an ASCII letter, `#` for either, and `*` for any character. The mask inserts other characters as literal separators. For example, `AAA-###-999` formats `ABC4D5678` as `ABC-4D5-678`.

```rust
// Phone number mask
let input = cx.new(|cx|
    InputState::new(window, cx)
        .mask_pattern("(999)-999-9999")
);

let input = cx.new(|cx|
    InputState::new(window, cx)
        .mask_pattern("AAA-###-999")
);

// Number with thousands separator
use gpui_kit::component::input::MaskPattern;

let input = cx.new(|cx|
    InputState::new(window, cx)
        .mask_pattern(MaskPattern::Number {
            separator: Some(','),
            fraction: Some(3),
        })
);
```

### Handle Input Events

```rust
let input = cx.new(|cx| InputState::new(window, cx));

cx.subscribe_in(&input, window, |view, state, event, window, cx| {
    match event {
        InputEvent::Change => {
            let text = state.read(cx).value();
            println!("Input changed: {}", text);
        }
        InputEvent::PressEnter { secondary } => {
            println!("Enter pressed, secondary: {}", secondary);
        }
        InputEvent::Focus => println!("Input focused"),
        InputEvent::Blur => println!("Input blurred"),
    }
});
```

### Custom Appearance

```rust
// Without default styling
Input::new(&input).appearance(false)

// Use in custom container
div()
    .border_b_2()
    .px_6()
    .py_3()
    .border_color(cx.theme().border)
    .bg(cx.theme().secondary)
    .child(Input::new(&input).appearance(false))
```

### Context Menu

```rust
// Turn off the right-click menu entirely, including a custom one.
let input = cx.new(|cx| InputState::new(window, cx).context_menu(false));

// Or replace the built-in menu with your own. The state's context menu must
// stay enabled, which is the default.
Input::new(&input).context_menu(|menu, window, cx| {
    // You can define your own actions and even utilize
    // built-in actions (cut, copy, paste, etc.)
    // to avoid having to re-implement that functionality.
    menu.menu("Custom Action", Box::new(CustomAction))
        .separator()
        .menu("Cut", Box::new(input::Cut))
        .menu("Copy", Box::new(input::Copy))
        .menu("Paste", Box::new(input::Paste))
})
```

Shift+F10 opens the same menu from the keyboard, below the caret, and keeps the selection.

A right-click outside the selection moves the cursor to the click. A right-click inside the selection keeps the selection and the cursor, so read `context_menu_offset()` to act on the text under the pointer, as a spelling menu does:

```rust
let state = input.clone();
Input::new(&input).context_menu(move |menu, _, cx| {
    // The UTF-8 offset under the pointer at the right-click that opened this menu.
    let Some(offset) = state.read(cx).context_menu_offset() else {
        return menu;
    };
    menu.menu(format!("Look up the word at {offset}"), Box::new(LookUp))
})
```

To keep the built-in items, add them after your own with
`default_context_menu(menu, state.read(cx).context_menu_capabilities())`.

### Touch Selection

On a touch screen, a long press selects the word under the finger and keeps
following the finger while it stays down. Lifting it opens an edit menu over
the selection with the commands that apply — `Cut`, `Copy`, `Paste`, and
`Select All` — and puts a grab handle at each end of the selection. Dragging a
handle moves that end; the other end stays put, and a multi-line input scrolls
when the finger reaches its edge. A long press on whitespace or in an empty
field places the caret and offers `Paste` and `Select All`.

The handles and the menu belong to the selection the gesture made. They
disappear as soon as anything else moves the selection — a tap, typing, an
arrow key, `Escape` — and the menu steps aside while the content scrolls under
a finger. Tapping the selected text brings the menu back.

Cut, Copy, and Paste go through the input's own actions, so a custom key
binding or an open completion menu sees them the same way. A read-only input
offers only `Copy` and `Select All`; a masked input keeps its value out of the
clipboard.

### Paste Hook

`on_paste` intercepts the clipboard before the default text insertion, so
pasted images and copied files can live in app-owned state instead of being
silently dropped. It is available on `Input`, `Textarea` and `Editor`.

```rust
use gpui_kit::ClipboardEntry;

let view = cx.entity().downgrade();
Textarea::new(&self.composer).on_paste(move |item, _, cx| {
    let images: Vec<_> = item.entries().iter().filter_map(|entry| match entry {
        ClipboardEntry::Image(image) => Some(image.clone()),
        _ => None,
    }).collect();
    if images.is_empty() {
        return false; // fall through to the default text insertion
    }
    view.update(cx, |this, cx| {
        // Store the images beside the input, e.g. as `Attachment`s.
        this.attachments.extend(images);
        cx.notify();
    }).ok();
    true // consumed, the input inserts nothing
})
```

Return `true` when the handler took the paste: the `input::Paste` action
stops there and the input inserts nothing. Return `false` to let the action
reach the engine, which inserts `clipboard.text()` as before. Copied files
arrive as `ClipboardEntry::ExternalPaths` through the same hook.

Known limit: on web `read_from_clipboard()` is `None` (text arrives through
the platform input handler); image paste there needs async clipboard access
and permission, and is out of scope.

### Cursor Blinking

A focused input blinks its cursor every 500 ms. Set `Theme::cursor_blink` to
change the policy for every Input, Textarea, Editor and OTP input in the
application, including inputs that are already focused:

```rust
use std::time::Duration;
use gpui_kit::component::{Theme, input::CursorBlink};

Theme::update(cx, |theme| {
    theme.cursor_blink = CursorBlink::blinking(Duration::from_millis(530))
        .with_idle_timeout(Duration::from_secs(5));
});

// Keep the cursor visible without blinking.
Theme::update(cx, |theme| theme.cursor_blink = CursorBlink::steady());
```

`Theme::update` projects the policy onto Base, so it survives theme and mode
changes. See [Base Input](../base/primitives/input.md#cursor-blinking) for the
timing rules.

## Examples

### Search Input

```rust
let search = cx.new(|cx|
    InputState::new(window, cx)
        .placeholder("Search...")
);

Input::new(&search)
    .prefix(Icon::new(IconName::Search).small())
```

### Currency Input

```rust
let amount = cx.new(|cx|
    InputState::new(window, cx)
        .mask_pattern(MaskPattern::Number {
            separator: Some(','),
            fraction: Some(2),
        })
);

div()
    .child(Input::new(&amount))
    .child(format!("Value: {}", amount.read(cx).value()))
```

### Form with Multiple Inputs

```rust
struct FormView {
    name_input: Entity<InputState>,
    email_input: Entity<InputState>,
}

v_flex()
    .gap_3()
    .child(Input::new(&self.name_input))
    .child(Input::new(&self.email_input))
```

## List

`list` shows a [List](list.md) under the field while the user types, and the input still accepts any text — the counterpart of an HTML `<input list>`. Use it when the field takes free text but known values help people type it, such as a host name or a metric. When the value must be one of the items, use [Combobox](combobox.md) instead. To complete a word at the caret, such as a `$variable` or an `@mention`, compose a menu around the input, as the Completion example in the Input story does.

```rust
struct HostDelegate {
    input: Entity<InputState>,
    api: Api,
    hosts: Vec<Host>,
    selected: Option<IndexPath>,
}

impl ListDelegate for HostDelegate {
    type Item = ListItem;

    // Replacing the returned task drops the previous one, so a timer at its
    // start debounces and an older query can never overwrite a newer one.
    fn perform_search(&mut self, query: &str, window: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
        let (api, query) = (self.api.clone(), query.to_string());
        cx.spawn_in(window, async move |list, cx| {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            let hosts = api.search_hosts(&query).await.unwrap_or_default();
            _ = list.update(cx, |list, cx| {
                list.delegate_mut().hosts = hosts;
                cx.notify();
            });
        })
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.hosts.len()
    }

    fn render_item(&mut self, ix: IndexPath, _: &mut Window, _: &mut Context<ListState<Self>>) -> Option<ListItem> {
        let host = self.hosts.get(ix.row)?;
        Some(ListItem::new(ix.row).child(host.name.clone()))
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix;
    }

    // Write what accepting means. It may differ from the row's label.
    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        if let Some(host) = self.selected.and_then(|ix| self.hosts.get(ix.row)) {
            let id = host.id.clone();
            self.input.update(cx, |input, cx| input.replace_all(id, window, cx));
        }
    }
}

let input = cx.new(|cx| InputState::new(window, cx));
let hosts = cx.new(|cx| ListState::new(HostDelegate::new(input.clone()), window, cx));

Input::new(&input).list(&hosts)
```

A fixed list is a delegate whose `perform_search` filters synchronously and returns `Task::ready(())`.

The delegate owns the search, like any `List`: matching, debouncing, sections, paging and rows. The popup shows while the delegate has rows or `loading` returns true, and only while the input has focus. With no rows it hides, because free text needs no "No results"; show a failed search as a row. Only typing searches, so a change made in code to an unfocused input does not. Write the accepted value in `confirm` or in a `ListEvent::Confirm` subscription; that change starts no search. A disabled or read-only input offers none.

Give each input its own `ListState`, created without `searchable`: the field is the search box, and a searchable list would show a second one inside the popup.

| Key | Action |
| --- | --- |
| Down | Highlight the next row, or open the popup |
| Up | Highlight the previous row; from the first, return to the typed text |
| Enter | Accept the highlighted row; with none, the input emits `InputEvent::PressEnter` as usual |
| Escape | Close the popup |

## Atomic inline tokens

Use inline tokens for mentions, file references or commands that should be selected
and deleted as a whole. For example, an input can display “Alice” as a token while
`value()` and Copy return its text, `@alice`.

### Insert a reference

Create the input state once, then insert a token when the user picks a reference:

```rust
use gpui_kit::component::input::{InlineToken, Input, InputState};

let input = cx.new(|cx| InputState::new(window, cx));

input.update(cx, |state, cx| {
    state.replace_with_token(
        InlineToken::new("person-1", "@alice").with_label("Alice"),
        window,
        cx,
    ).expect("valid reference");
});

Input::new(&input)
```

`replace_with_token` replaces the selection, or inserts at the caret. It does not
add a space. To replace a completion query such as `@ali`, use
`replace_range_with_token(range, token, window, cx)`. Rust ranges are half-open
UTF-8 byte ranges; use byte offsets such as those returned by `str::find`.

The ID names the referenced resource, so two mentions of the same person carry
the same ID. Use `text` for the value to copy or submit and `with_label` for its
displayed name. Omit `with_label` to display the text itself.

Users can move the caret to either side of a token, click it to select it, or
delete it with Backspace/Delete. A selection that crosses part of a token
includes the whole token. Undo/Redo restores both its text and reference.
Pasting inserts plain text.

### Customize appearance and opening a reference

Tokens render as an `InputToken` by default. The `token` slot supplies the
element for each token; return one with an icon from it, and use
`on_token_click` to open the reference:

```rust
use gpui_kit::component::{
    IconName,
    input::{InputToken, InlineTokenClickEvent},
};

Input::new(&input)
    .token(|token, _, _| {
        InputToken::new(token).icon(IconName::File)
    })
    .on_token_click(|event: &InlineTokenClickEvent, _, _| {
        // Look up event.token().id() and open its resource.
    });
```

You can also return your own single-row element. Keep it within the input's line
height; content wider than the available row is clipped. Read selection and
readonly/disabled state from the renderer's context. Do not edit the input from
the renderer; event callbacks may update it. Keep hover and selection styles the
same size. Tokens are measured whenever they render, so an element that grows once
its data arrives reflows on the next frame.

A click selects the token and then opens it; dragging or Shift-selecting a token
does not open it. Readonly inputs allow
opening references; disabled inputs do not. To offer a keyboard shortcut for
opening an exactly selected token, bind `ActivateToken` to a key of your choice;
assistive technology reaches the same listener through the token's click action.
Add a menu item for it through `context_menu` when your application has a name
for the reference, such as "Open file".

### Show a tooltip or preview on hover

Use `on_token_hover` to react to pointer presence without changing the document.
Hover never selects or edits; it reports entry and exit so the application can
show a tooltip, preview, or status detail:

```rust
use gpui_kit::component::input::InlineTokenHoverEvent;

Input::new(&input)
    .on_token_hover(|event: &InlineTokenHoverEvent, _, _| {
        if event.is_hovered() {
            // Look up event.token().id() and show its preview.
        }
        // `false` means the pointer left the token: dismiss the preview.
    });
```

The event carries the token, its byte `range()`, the measured `bounds()`, and
`is_hovered()`. Disabled tokens never report hover entry, matching click;
readonly tokens do. Removing, replacing, or disabling a hovered token still
sends its exit event so tooltips dismiss. Keep hover and selection styles the
same size so the row does not shift under the pointer.

If your token includes a button, consume its mouse-down and click events so that
it does not also open the reference. Apply `token.is_disabled()` to every child
action, including accessibility actions, and `token.is_readonly()` to actions
that change the content.

### Render a token outside an input

An editor that draws its own document, such as one built on `editor_host`, can
show the same token with `InputToken::label`. It is as tall as a line of the
surrounding text. `selected` and `disabled` set its state, and `Styled` methods
such as `h` and `max_w` change its size:

```rust
use gpui_kit::component::{IconName, Selectable as _, input::InputToken};

InputToken::label("gpui-kit")
    .icon(IconName::File)
    .selected(is_selected)
```

The token only draws. Wrap it in your own element for focus, a tooltip, opening
the reference and its accessible name, as `Input` does for its tokens. When
rendering multiple tokens outside an input, give each occurrence a wrapper with
a unique ID to scope its retained state. A wrapper that sets its own line
height, such as a `Button`, changes the token's height too. Pass your editor's
line height to `h` in that case.

### Save, restore and submit

Use `content()` to keep the text and references together when saving a draft:

```rust
let draft = input.read(cx).content();

// Restore the saved draft later: `set_value` takes plain text or content.
input.update(cx, |state, cx| {
    state.set_value(draft, window, cx);
});
```

To restore data from your own storage, build an `InputContent` from the text and
attach each token to its byte range. `with_token` validates the range against the
text as you go, so a content value is always consistent by the time it is set:

```rust
use gpui_kit::component::input::InputContent;

let draft = InputContent::new("Ask @alice")
    .with_token(4..10, InlineToken::new("person-1", "@alice").with_label("Alice"))?;
```

At submission time, read a fresh `content()`: `text()` is the message, and
`tokens()` contains the references still present in it. Use each token's ID to
look up its resource and handle missing resources before sending.

`set_value` clears undo history and does not emit `InputEvent::Change`. Passing
plain text removes every token, even if the text is unchanged. Passing content
restores its tokens, except in modes that cannot show them. Use `replace_all` for
an undoable plain-text replacement in an editable input. Token edits,
including adding a reference to existing text, emit `InputEvent::Change`.
Undo and redo do nothing in a read-only or disabled input. Their history is kept
for when the input is editable again. Programmatic updates still work in these
modes but are not recorded, so one that changes the text clears the history.
Check these states in application commands that should be unavailable to users.

### Derive tokens from the text

To show part of the typed text as a token, such as `**bold**` while the caret is
elsewhere, pass the current text with its tokens to `set_tokens`. It keeps the
text, the selections and the undo history, and does not emit `InputEvent::Change`:

```rust
use gpui_kit::component::input::{InlineToken, InputContent};

input.update(cx, |state, cx| {
    let content = InputContent::new(state.value())
        .with_token(2..7, InlineToken::new("bold", "**b**"))
        .expect("the text holds `**b**` at 2..7");
    // Rejected while a caret is inside 2..7: the text stays plain.
    state.set_tokens(content, cx).ok();
});
```

`set_tokens` returns `TextMismatch` when the content holds other text and
`SplitsSelection` when a token would cut through a selection or a caret; the
tokens stay as they were. Undo and Redo replay the text with the tokens recorded
for each edit and drop a token that an undone edit cuts through, so call
`set_tokens` again after each change to keep derived tokens current.

### Validation and supported inputs

Tokens work with Input and Textarea. They are not available in Editor,
NumberInput, formatted masks or password fields. A token's ID must not be blank;
its text and label must be nonempty, single-line strings without control
characters. Ranges cannot overlap or split a Unicode grapheme (such as an emoji
or a character with a combining accent), and each token's text must match its
range when restoring a draft.

Token operations return `Result<_, InlineTokenError>`. A rejected operation leaves
the input unchanged. If insertion returns `CompositionActive`, wait until the
user finishes composing with their input method before inserting the token.

### JavaScript

Create and keep an `InputState` in `init()`, then render an Input with that state.
JavaScript ranges use **UTF-16 string offsets**, matching `slice()` and `indexOf()`:

```javascript
import { Input, InputState } from "gpui-component";

// In init():
this.input = InputState();
this.input.set_value({
  text: "🙂 @alice",
  tokens: [{
    range: { start: 3, end: 9 },
    token: { id: "person-1", text: "@alice", label: "Alice" },
  }],
});

// In render():
new Input(this.input)
  .on_token_click((event, cx) => {
    // Look up event.token.id and open its resource.
  })
  .on_token_hover((event, cx) => {
    // event.hovered is true on entry and false on exit; show or dismiss a preview.
  });
```

Use `replace_with_token` or `replace_range_with_token` to insert references,
`content()` and `set_value(content)` to save and restore drafts, and `tokens()` to
read the current references. To remove a reference, pass its current range to
`set_selected_range`, then call `replace("")`. Returned snapshots are independent
objects; changing one does not update the input. Make edits from initialization,
event or task callbacks, not from renderers.

Token validation errors expose an `error.code`, such as `InvalidBoundary` or
`CompositionActive`; invalid argument shapes also throw. Textarea offers the same
methods on `TextareaState()`. If you use `gpui-base`, construct these states with
`InputState.new()` or `TextareaState.new()` instead.
