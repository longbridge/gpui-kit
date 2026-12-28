---
title: GPUI Kit
description: A Rust desktop application framework built on GPUI with unstyled primitives, 75+ styled components, and optional JavaScript extensions.
---

# GPUI Kit

GPUI Kit is a Rust framework for building native desktop applications on macOS, Windows, and Linux. Add one crate—`gpui-kit`—to get GPUI, unstyled interaction primitives, 75+ styled components, and default icons.

## Where to start

- **New to GPUI Kit?** Install platform tools in [Installation](./installation.md), then build your first window in [Getting Started](./getting-started.md).
- **Looking for UI controls?** Browse the [GPUI Component catalog](../component/index.md) for buttons, inputs, tables, editors, and dock layouts.
- **Building your own design system?** Use the unstyled primitives and overlays in [GPUI Base](../base/index.md).
- **Adding JavaScript extensions?** Embed a sandboxed scripting host with [GPUI Shell](../shell/index.md).

## Architecture at a glance

An application normally depends only on `gpui-kit` and adds `gpui-shell` separately when scripting is needed.

| Crate | Role | When you use it |
| --- | --- | --- |
| `gpui-kit` | Umbrella entry point (`use gpui_kit::*;`) | Default dependency for applications; bundles GPUI, Base, Component, and icons |
| `gpui-component` | 75+ styled components, themes, tables, dock, code editor | Fast path for a cohesive macOS/Windows-inspired desktop UI |
| `gpui-base` | Unstyled behavior, focus, overlays, virtual lists, motion, tokens | Reusable interaction infrastructure under your own visual system |
| `gpui-shell` | Sandboxed JavaScript extension host | Optional runtime for capability-gated plugins and scripts |
| `gpui` | Underlying rendering, layout, entity, and window runtime | Re-exported by `gpui-kit`; pinned to matching upstream releases ([FAQ](./faq.md)) |

## Recommended learning path

Follow the sidebar from top to bottom—each group builds on the previous one:

1. **Get Started:** complete [Installation](./installation.md) and [Getting Started](./getting-started.md) to run your first interactive window.
2. **Core Concepts:** learn how [Entity](./entity.md), [Context](./context.md), [Render](./render.md), [RenderOnce](./render-once.md), and [Window](./window.md) manage state and redraws.
3. **Interaction & Async:** wire keyboard [Focus](./focus.md), [Action](./action.md), [KeyBinding](./keybinding.md), [Event](./event.md), and background [Task](./task.md).
4. **Layout, Styling & Drawing:** style trees with [Style](./style.md), or draw custom controls with [Element](./element.md), [Paint](./paint.md), and [Animation](./animation.md).
5. **Testing & Shipping:** verify apps with [Accessibility](./accessibility.md) and [Testing](./test.md), measure with [FPS Monitor](./fps.md), and ship via [Packaging](./packaging.md).

Once your first window works, review the [Design Guides](./design-guides.md) and [Coding Guides](./coding-guides.md) for desktop UI and ownership conventions.

## Capabilities

- **75+ components and primitives:** forms, navigation, overlays, menus, tables, trees, charts, Markdown/HTML rendering, and dock layouts.
- **High-volume data & editing:** virtualized lists and data tables for hundreds of thousands of rows, plus a 200K-line code editor with Tree-sitter highlighting and LSP diagnostics.
- **Native feel & accessibility:** desktop controls inspired by macOS and Windows, with AccessKit roles, states, and keyboard navigation built in.
- **Headless UI testing:** drive real pointer, keyboard, focus, layout, and accessibility flows in automated tests.
- **High refresh & typed motion:** targets 120 Hz displays when the full frame workload fits within an ~8.3 ms budget ([FPS Monitor](./fps.md#120-hz-is-a-frame-budget-not-a-refresh-promise)), paired with allocation-free [GPUI Base Motion](../base/motion.md).
- **Cross-platform:** one Rust codebase for macOS, Windows, and Linux, plus the browser through [WebAssembly](./webassembly.md).

## Maturity

GPUI Kit's desktop components run in production applications on macOS, Windows, and Linux. The same components also run in the browser; [WebAssembly](./webassembly.md) lists the platform differences. Capabilities outside the stable path carry a label under the page title; unmarked pages are **Stable**.

| Label | Meaning |
| --- | --- |
| **Stable** | Used in production desktop applications on macOS, Windows, and Linux. |
| **Preview** | Usable and documented; API and edge-case behavior may still evolve. |
| **Experimental** | Works with known gaps; validate for your product before depending on it. |
| **Platform-dependent** | Availability or behavior varies by operating system or target; see the page for details. |

## Community & License

- [GitHub Repository](https://github.com/longbridge/gpui-kit)
- [Issue Tracker](https://github.com/longbridge/gpui-kit/issues)
- [Contributing Guide](https://github.com/longbridge/gpui-kit/blob/main/CONTRIBUTING.md)
- [FAQ](./faq.md) — how GPUI Kit relates to Zed's GPUI, `gpui-pre`, and GPUI Fast

Licensed under Apache-2.0.
