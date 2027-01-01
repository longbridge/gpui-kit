---
title: Resizable
description: Panel groups and resize handles for user-adjustable split layouts.
order: 23
---

# Resizable

Panel groups and resize handles for user-adjustable split layouts.

Like every `gpui-base` primitive, Resizable supplies behavior and semantic structure without imposing a product visual language. Apply GPUI styles and compose the exported parts to match your design system.

## Example

The [single native Cargo entrypoint](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/native/src/bin/components.rs) selects this primitive from the [shared showcase implementation](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/showcase/mod.rs). The same showcase is compiled once for the WASM preview above.

```bash
cargo run -p gpui-base-examples -- resizable
```

## Import

```rust
use gpui_kit::base::{ResizablePanel, ResizablePanelGroup, ResizableState, h_resizable, resizable_panel};
```

## Anatomy and API

The example composes `ResizablePanel`, `ResizablePanelGroup`, `ResizableState`. GPUI's standard styling and event traits provide presentation; these base types provide the interaction structure.

The authoritative module is [`components/resizable.rs`](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/showcase/components/resizable.rs). Native and browser previews compile this same file.

## State and events

Panel sizes live in resizable state; dragging handles updates adjacent panels subject to minimums. When the container resizes, the panels keep their proportions, except a panel marked `fixed()`, which keeps its size.

Keep controlled state on the parent render type or in a GPUI entity. Update it in callbacks and call `cx.notify()`; do not recreate persistent entities during every render.

## Handle appearance

Base owns a handle's hit band, its cursor and the drag; what is painted inside it is the consumer's. `ResizeHandleRenderer` is handed a `ResizeHandleContext` carrying the axis and a `ResizeHandleState` — `Idle`, `Hovered`, `Pressed` or `Dragging`. The last two are tracked by base because a drag takes the pointer out of the nine-pixel band almost at once, so GPUI's hover reads false for most of a drag.

Base draws the focus ring over whatever a renderer painted, so a renderer does not handle keyboard focus.

Returning `None` keeps base's own one-pixel line, so a renderer can override some handles and leave the rest alone.

## Standalone handle

`resize_handle(id, axis)` builds the same handle for an edge no panel group owns. The drag goes through the handle's own `on_drag`, and what it resizes stays with the caller. The handle also implements `InteractiveElement` and `StatefulInteractiveElement`, so `on_drag_move`, `on_hover`, `on_double_click` and any other listener attach the usual way. `inside(HandleEdge)` keeps the band within its container; without it the band straddles the boundary.

## Complete Rust example

The complete implementation used by the runnable showcase is embedded directly from Rust source:

<<< ../../../crates/base/examples/showcase/components/resizable.rs{rust}

The command above supplies application initialization, window creation, and shared `BaseShowcase` state.

## Accessibility

Each handle of a panel group that can move is a Tab stop. Clicking or dragging a handle does not move the focus.

| Key | Action |
| --- | --- |
| <kbd>←</kbd> <kbd>→</kbd> | Move the handle of a horizontal group by 10px |
| <kbd>↑</kbd> <kbd>↓</kbd> | Move the handle of a vertical group by 10px |
| <kbd>Home</kbd> <kbd>End</kbd> | Move the handle as far as the panels' size ranges allow |

A key resizes by the same rules as a drag, and calls `on_resize` once if it moved the handle. Assistive technology sees a splitter whose value is the handle's position in pixels from the start of the group, with the range it can move in.

A standalone handle does not know what it resizes, so its caller provides the keyboard alternative. Preserve usable minimum panel sizes.

## Notes

Use stable element IDs where accepted. Verify focus, hover, active, selected, disabled, reduced-motion, and high-contrast appearances in the consuming design system.
