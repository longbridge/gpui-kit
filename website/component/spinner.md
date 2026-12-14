---
title: Spinner
description: Displays an animated loading showing the completion progress of a task.
---

# Spinner

Spinner element displays an animated loading. Perfect for showing loading states, progress spinners, and other visual feedback during asynchronous operations. Features customizable icons, colors, sizes, and rotation animations.

## Import

```rust
use gpui_kit::component::spinner::Spinner;
```

## Usage

### Basic

```rust
// Default loader icon
Spinner::new()
```

### Spinner with Custom Color

```rust
use gpui_kit::component::ActiveTheme;

// Blue spinner
Spinner::new()
    .color(cx.theme().blue)

// Green spinner for success states
Spinner::new()
    .color(cx.theme().green)

// Custom color
Spinner::new()
    .color(cx.theme().cyan)
```

### Spinner Sizes

```rust
// Extra small spinner
Spinner::new().xsmall()

// Small spinner
Spinner::new().small()

// Medium spinner (default)
Spinner::new()

// Large spinner
Spinner::new().large()

// Custom size
Spinner::new().with_size(px(64.))
```

### Spinner with Custom Icon

```rust
use gpui_kit::component::IconName;

// Loading circle icon
Spinner::new()
    .icon(IconName::LoaderCircle)

// Large loading circle with custom color
Spinner::new()
    .icon(IconName::LoaderCircle)
    .large()
    .color(cx.theme().cyan)

// Different loading icons
Spinner::new()
    .icon(IconName::Loader)
    .color(cx.theme().primary)
```

## Available Icons

The Spinner component supports various loading and progress icons:

### Loading Icons

- `Loader` (default) - Rotating line spinner
- `LoaderCircle` - Circular loading spinner

### Other Compatible Icons

- Any icon from the `IconName` enum can be used, though loading-specific icons work best with the rotation animation

### Theme-wide loading indicator

Register a renderer once for each theme name to replace its default loading
indicator everywhere, including inside Buttons, Inputs, Markers and Attachments.
The renderer is selected when the Spinner renders, so switching themes also
switches their indicators. Themes without a registration keep the built-in spinner.

```rust
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, ThemeRegistry,
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;

let name = cx.theme().theme_name().clone();
ThemeRegistry::global_mut(cx).set_loading_indicator(name, |indicator, _, _| {
    Spinner::new()
        .icon(IconName::LoaderCircle)
        .with_size(indicator.size())
        .when_some(indicator.color(), |spinner, color| spinner.color(color))
});
```

This compact example returns a Spinner with an explicit icon. The callback may
instead return any `IntoElement`, such as an application-owned canvas animation.
It creates a fresh element for each use and receives the requested `Size` and
optional color. `None` means inherit text color. A custom renderer owns its
animation and must honor reduced motion; it can inspect the current window and
application context, including the active theme.

Register the light and dark configuration names separately when they belong to
one theme family. Registrations survive theme file reloads and can be made before
the theme is loaded. Registering the same name replaces its renderer. Call
`remove_loading_indicator(name)` on the registry to restore the built-in spinner.
Changes through `ThemeRegistry::global_mut(cx)` refresh via the theme observer.

Explicit `Spinner::icon`, `Spinner::ease` and `Button::loading_icon` choices keep
their existing appearance. A renderer that returns a Spinner must set an explicit
icon or easing to avoid invoking itself recursively. Skeleton placeholders and
progress indicators use their own separately registered renderer.

The Spinner Story's “Theme indicator” section demonstrates an animated custom
renderer and a loading Button sharing the registration.

## Animation

The Spinner component features a built-in rotation animation:

- **Duration**: 0.8 seconds (configurable via speed parameter)
- **Easing**: Ease-in-out transition
- **Repeat**: Infinite loop
- **Transform**: 360-degree rotation

## Size Reference

| Size        | Method              | Approximate Pixels |
| ----------- | ------------------- | ------------------ |
| Extra Small | `.xsmall()`         | ~12px              |
| Small       | `.small()`          | ~14px              |
| Medium      | (default)           | ~16px              |
| Large       | `.large()`          | ~24px              |
| Custom      | `.with_size(px(n))` | n px               |

## Examples

### Loading States

```rust
// Simple loading spinner
Spinner::new()

// Loading with custom color
Spinner::new()
    .color(cx.theme().blue)

// Large loading spinner
Spinner::new()
    .large()
    .color(cx.theme().primary)
```

### Different Loading Icons

```rust
// Default loader (line spinner)
Spinner::new()
    .color(cx.theme().muted_foreground)

// Circle loader
Spinner::new()
    .icon(IconName::LoaderCircle)
    .color(cx.theme().blue)

// Large circle loader with custom color
Spinner::new()
    .icon(IconName::LoaderCircle)
    .large()
    .color(cx.theme().green)
```

### Status Spinners

```rust
// Loading state
Spinner::new()
    .small()
    .color(cx.theme().muted_foreground)

// Processing state
Spinner::new()
    .icon(IconName::LoaderCircle)
    .color(cx.theme().blue)

// Success processing (still animating)
Spinner::new()
    .icon(IconName::LoaderCircle)
    .color(cx.theme().green)
```

### Size Variations

```rust
// Extra small for inline text
Spinner::new()
    .xsmall()
    .color(cx.theme().muted_foreground)

// Small for buttons
Spinner::new()
    .small()
    .color(cx.theme().primary_foreground)

// Medium for general use (default)
Spinner::new()
    .color(cx.theme().primary)

// Large for prominent loading states
Spinner::new()
    .large()
    .color(cx.theme().blue)

// Custom size for specific requirements
Spinner::new()
    .with_size(px(32.))
    .color(cx.theme().orange)
```

### In UI Components

```rust
// In a button
Button::new("submit-btn")
    .loading(true)
    .icon(
        Spinner::new()
            .small()
            .color(cx.theme().primary_foreground)
    )
    .label("Loading...")

// In a card header
div()
    .flex()
    .items_center()
    .gap_2()
    .child("Processing...")
    .child(
        Spinner::new()
            .small()
            .color(cx.theme().muted_foreground)
    )

// Full-screen loading
div()
    .flex()
    .items_center()
    .justify_center()
    .h_full()
    .w_full()
    .child(
        Spinner::new()
            .large()
            .color(cx.theme().primary)
    )
```

## Performance Considerations

- The animation uses CSS transforms for optimal performance
- Multiple spinners on the same page share the same animation timing
- The component is lightweight and suitable for frequent updates
- Consider using smaller sizes for better performance with many spinners

## Common Patterns

### Conditional Loading

```rust
// Show spinner only when loading
.when(is_loading, |this| {
    this.child(
        Spinner::new()
            .small()
            .color(cx.theme().muted_foreground)
    )
})
```

### Loading with Text

```rust
// Loading text with spinner
h_flex()
    .items_center()
    .gap_2()
    .child(
        Spinner::new()
            .small()
            .color(cx.theme().primary)
    )
    .child("Loading data...")
```

### Overlay Loading

```rust
// Full overlay with spinner
div()
    .absolute()
    .inset_0()
    .flex()
    .items_center()
    .justify_center()
    .bg(cx.theme().background.alpha(0.8))
    .child(
        v_flex()
            .items_center()
            .gap_3()
            .child(
                Spinner::new()
                    .large()
                    .color(cx.theme().primary)
            )
            .child("Loading...")
    )
```

## Three independent theme renderers

Register `set_loading_indicator`, `set_progress_indicator` and
`set_refresh_indicator` independently. Each has a corresponding
`remove_*_indicator` method to restore its built-in appearance. Registering one
does not replace the others. Register each light/dark theme name separately.

- `Spinner` uses the loading renderer, including default spinners in existing components.
- `progress::Progress` and `progress::ProgressCircle` share the progress renderer.
  `ProgressIndicatorContext::variant()` distinguishes `Bar` from `Compact`.
  `value()` is the actual measured percentage, `Some(0.0..=100.0)`, or `None`
  for indeterminate progress.
- `spinner::RefreshIndicator::new()` uses the refresh renderer and otherwise
  spins the built-in refresh icon. An ordinary refresh icon does not opt in.

The progress components keep their stable IDs, layout, children, accessible
names and numeric values. Return artwork filling the allocated frame. The
context's `size()` supplies its resolved square side or track height, `color()`
its effective color, and `is_rtl()` the bar's direction. A theme may use one
multi-state widget behind adapters or completely separate widgets.

Renderers own animation and reduced-motion behavior; measured progress changes
must remain visible. Returning the same theme-aware component from its renderer
would recurse. Skeletons remain separate, and explicit spinner icons/easing or
button loading icons retain their overrides.
