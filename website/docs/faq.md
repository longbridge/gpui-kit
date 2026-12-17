---
title: FAQ
description: How GPUI Kit relates to Zed's GPUI, gpui-pre snapshots, configuring GPUI Fast, and direct-GPUI macOS text rendering.
order: -13.5
---

# FAQ

## Is GPUI Kit a fork of Zed's GPUI?

No. GPUI Kit is a framework layered on top of GPUI, the UI framework from Zed
Industries. It adds `gpui-base`, `gpui-component` and `gpui-shell`; it does not
modify GPUI itself. GPUI Kit is developed by Longbridge and is not an official
Zed project.

## What are the `gpui-pre-*` crates?

They are unmodified snapshots of Zed's GPUI crates, published to crates.io under
the `gpui-pre` name because Zed does not publish GPUI there regularly. The
[Release GPUI](https://github.com/native-shell/publisher/blob/main/.github/workflows/gpui-pre.yml)
workflow publishes a fresh snapshot from Zed's repository every week, with Zed's
license and notices intact.

GPUI Kit pins one snapshot as its default backend (currently `{{gpui_pre_version}}`),
so `gpui-pre` is a package name for upstream GPUI, not a separate framework.
Most applications only list `gpui-kit` and never need to name `gpui-pre`
directly. A newer `gpui-pre` snapshot on crates.io does not by itself mean the
current `gpui-kit` release supports it.

## What is GPUI Fast, and how does it relate to GPUI Kit?

[GPUI Fast](https://github.com/longbridge/gpui-fast) is a separate,
performance-focused fork of GPUI that regularly syncs from upstream. It is an
alternative backend, not part of GPUI Kit's component layers. GPUI Kit uses
upstream GPUI by default and switches to GPUI Fast only when the `gpui-fast`
feature is enabled; application code stays the same.

## Which one should I use?

- Start with the default (`gpui-pre`, upstream GPUI) for the closest match to
  Zed's GPUI.
- Enable `gpui-fast` when rendering performance matters, for example large lists
  or tables, after measuring it in your application.
- Depend on GPUI directly, without GPUI Kit, if you only need the rendering
  foundation and want to build every component yourself.

## Configuring GPUI Fast

Enable the `gpui-fast` feature on `gpui-kit` to switch rendering, layout, and
platform layers to GPUI Fast without changing application imports or adding a
`[patch]` section:

```toml
[dependencies]
gpui-kit = { version = "{{gpui_kit_version}}", features = ["gpui-fast"] }
```

- **Popup overflow:** menus, popovers, tooltips, and dropdowns can extend beyond
  window edges on macOS, Windows, Wayland, and composited X11; dialogs, sheets,
  and notifications stay inside the window.
- **Side-by-side comparison:** in a checkout of this repository, compare
  backends with `cargo run` and `cargo run --features gpui-fast`.
- **Skip compiling upstream GPUI:** set `default-features = false` and enable
  `gpui-fast` plus only the layers you need (for example `component`, `assets`,
  `test-support`, `inspector`, or `profiler`).
- **Additive Cargo features:** upstream GPUI still compiles if another crate in
  your workspace enables `gpui-pre`. Do not mix `gpui-kit`'s Fast types with a
  direct upstream GPUI dependency.
- **Standalone crates:** if you depend directly on `gpui-base`,
  `gpui-component`, `gpui-kit-assets`, `gpui-fps`, `gpui-webview`, or
  `gpui-shell`, enable their `gpui-fast` feature too (`gpui-kit-assets` also
  needs `bundled` for `Assets`, `AllAssets`, and `icon_assets!`).

## macOS text rendering for direct GPUI dependencies

:::note Skip if you depend on `gpui-kit`
`gpui-kit` already enables macOS text rendering. This section applies **only**
to applications that depend directly on `gpui-pre` without `gpui-kit`.
:::

On a direct GPUI dependency, enable the `font-kit` feature on
`gpui-pre-platform` (keeping both snapshot versions aligned), or macOS windows
will open without text:

```toml
[dependencies]
gpui = { package = "gpui-pre", version = "={{gpui_pre_version}}" }
gpui_platform = { package = "gpui-pre-platform", version = "={{gpui_pre_version}}", features = ["font-kit"] }
```

Confirm on macOS with `cargo tree -e features -i gpui-pre-macos` and verify
`font-kit` appears. Do not add `features = ["font-kit"]` to `gpui` or
`gpui-kit`, and do not add these entries to a `gpui-kit` project.

## Will GPUI Kit be merged back into Zed's GPUI?

GPUI Kit is meant to be its own project built on GPUI, not a staging area for
Zed. GPUI Fast follows upstream GPUI, but there is no commitment to upstream
GPUI Kit components or GPUI Fast changes into Zed's GPUI.
