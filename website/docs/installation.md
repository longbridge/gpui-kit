---
title: Installation
description: Install Rust, platform build tools, and the gpui-kit crate for macOS, Windows, and Linux desktop apps.
order: -1
---

# Installation

Prepare your platform build tools and Rust toolchain, then add `gpui-kit` to your project. This guide covers desktop targets; see [WebAssembly](./webassembly.md) or [Mobile](./mobile.md) for other targets.

## 1. Install platform build tools

<div class="doc-tabs" role="group" aria-label="Operating system">
  <input class="doc-tabs__input" type="radio" name="install-platform-en" id="install-macos-en" checked>
  <input class="doc-tabs__input" type="radio" name="install-platform-en" id="install-windows-en">
  <input class="doc-tabs__input" type="radio" name="install-platform-en" id="install-linux-en">
  <div class="doc-tabs__list">
    <label for="install-macos-en">macOS</label>
    <label for="install-windows-en">Windows</label>
    <label for="install-linux-en">Linux</label>
  </div>
  <div class="doc-tabs__panels">
    <section class="doc-tabs__panel">
      <ul>
        <li><strong>macOS 15 or later</strong></li>
        <li><strong>Xcode Command Line Tools:</strong> install with <code>xcode-select --install</code>, then verify with <code>xcode-select -p</code>.</li>
      </ul>
    </section>
    <section class="doc-tabs__panel">
      <ul>
        <li><strong>Windows 10 or later</strong></li>
        <li><strong>Visual Studio 2022 Build Tools</strong> (or Community) with the <strong>Desktop development with C++</strong> workload (MSVC + Windows SDK). Use the <code>msvc</code> Rust toolchain, not <code>gnu</code>.</li>
        <li><strong>CMake on <code>PATH</code>:</strong> verify with <code>cmake --version</code> in the same terminal you use for Cargo.</li>
      </ul>
    </section>
    <section class="doc-tabs__panel">
      <p>Verified on Ubuntu 24.04 (matches <code>script/install-linux.sh</code>; install equivalent dev packages on other distros):</p>
      <pre><code class="language-bash">sudo apt update
sudo apt install -y gcc g++ clang libfontconfig-dev libwayland-dev \
  libwebkit2gtk-4.1-dev libxkbcommon-x11-dev libx11-xcb-dev \
  libssl-dev libzstd-dev libasound2-dev vulkan-validationlayers libvulkan1</code></pre>
      <p><code>libasound2-dev</code> is only needed for the <code>speech</code> feature. Running a window requires a graphical Wayland or X11 session with a working Vulkan GPU driver.</p>
    </section>
  </div>
</div>

## 2. Install Rust and Cargo

Install Rust via [rustup](https://rust-lang.org/tools/install/) (**Rust 1.100 or later** is required for the current dependency graph, because `gpui-pre-macros` {{gpui_pre_version}} uses `str::trim_prefix`).

Verify in the terminal you will build from:

```sh
rustc --version
cargo --version
```

On Windows, confirm `rustup show active-toolchain` reports an `msvc` target.

## 3. Add `gpui-kit`

Add one dependency under `[dependencies]` in your `Cargo.toml`:

```toml
[dependencies]
gpui-kit = "{{gpui_kit_version}}"
```

This pulls in matching GPUI crates, `gpui-base`, `gpui-component`, and default icon assets—no separate GPUI entry is needed. Import GPUI with `use gpui_kit::*;` and reach layers via `gpui_kit::component`, `gpui_kit::base`, `gpui_kit::assets`, and `gpui_kit::platform`.

- **Starting a new app?** Continue straight to [Getting Started](./getting-started.md).
- **Working from a repo checkout?** Run `cargo run -p hello_world` from the repository root (the first build takes a few minutes). A window opens with “Hello, World!” and a **Let's Go!** button that prints `Clicked!` in the terminal.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| `cargo` or `rustc` not found | Install via rustup, open a new terminal, and rerun `rustc --version`. |
| Unsupported Rust version (`E0658`) | Update your active toolchain with `rustup update` (Rust 1.100+ required). |
| Windows missing `link.exe` or Windows SDK | Install the Visual Studio C++ workload and switch to the `msvc` Rust toolchain. |
| Linux missing `pkg-config`, X11, Wayland, fontconfig, or WebKit headers | Install the Ubuntu packages above (plus `pkg-config` if missing), or your distro's equivalents. |
| Linux compiles but shows no window | Run inside a Wayland or X11 graphical session with an active Vulkan GPU driver (`libvulkan1` alone is not a GPU driver). |
| macOS opens a window with no text | Only affects direct GPUI dependencies (`gpui-kit` already enables text rendering). See [FAQ: macOS text rendering](./faq.md#macos-text-rendering-for-direct-gpui-dependencies). |
| Cargo cannot resolve `gpui-pre` or APIs mismatch | Keep `gpui-kit` as the single version source; do not override individual `gpui-pre-*` crates. In a repo checkout, use the checked-in `Cargo.lock`. |

## Improve development runtime performance

Debug builds leave GPUI, layout, and text shaping unoptimized, which makes `cargo run` feel sluggish. Optimize just the framework crates in your root `Cargo.toml` while keeping your own code in Debug mode:

```toml
[profile.dev.package]
gpui-pre = { opt-level = 3 }
gpui-component = { opt-level = 3 }
gpui-kit = { opt-level = 3 }
gpui-kit-assets = { opt-level = 3 }
gpui-pre-platform = { opt-level = 3 }
rustybuzz = { opt-level = 3 }
taffy = { opt-level = 3 }
ttf-parser = { opt-level = 3 }
```

:::note Runtime speed, not compile speed
This makes your running app much smoother during development, at the cost of a slightly longer first compile. Leave proc-macro crates like `gpui-pre-macros` out—they only run inside the compiler.
:::

## Optional configurations

- **Wayland-only Linux builds:** Linux enables both Wayland and X11 by default. To drop the `libxkbcommon-x11` runtime requirement while keeping components and icons, set `gpui-kit = { version = "{{gpui_kit_version}}", default-features = false, features = ["component", "assets"] }` (add `"x11"` back later if needed).
- **GPUI Fast backend, `gpui-pre`, and direct GPUI dependencies:** see [FAQ](./faq.md#configuring-gpui-fast) for enabling `gpui-fast`, why the upstream snapshot is named `gpui-pre`, and direct-GPUI macOS `font-kit` setup.
