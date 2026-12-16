---
title: 安装
description: 安装 Rust、平台构建工具与 gpui-kit，准备在 macOS、Windows 和 Linux 上开发桌面应用。
order: -1
---

# 安装

先准备好平台构建工具和 Rust 工具链，再把 `gpui-kit` 加入项目。本文面向桌面目标；浏览器和移动端请分别参阅 [WebAssembly](./webassembly.md) 与[移动端](./mobile.md)。

## 1. 安装平台构建工具

<div class="doc-tabs" role="group" aria-label="操作系统">
  <input class="doc-tabs__input" type="radio" name="install-platform-zh" id="install-macos-zh" checked>
  <input class="doc-tabs__input" type="radio" name="install-platform-zh" id="install-windows-zh">
  <input class="doc-tabs__input" type="radio" name="install-platform-zh" id="install-linux-zh">
  <div class="doc-tabs__list">
    <label for="install-macos-zh">macOS</label>
    <label for="install-windows-zh">Windows</label>
    <label for="install-linux-zh">Linux</label>
  </div>
  <div class="doc-tabs__panels">
    <section class="doc-tabs__panel">
      <ul>
        <li><strong>macOS 15 或更高版本</strong></li>
        <li><strong>Xcode Command Line Tools：</strong>运行 <code>xcode-select --install</code> 安装，再用 <code>xcode-select -p</code> 确认输出有效路径。</li>
      </ul>
    </section>
    <section class="doc-tabs__panel">
      <ul>
        <li><strong>Windows 10 或更高版本</strong></li>
        <li><strong>Visual Studio 2022 Build Tools</strong>（或 Community），勾选 <strong>Desktop development with C++</strong> workload（含 MSVC 与 Windows SDK）。Rust 请使用 <code>msvc</code> 工具链，而非 <code>gnu</code>。</li>
        <li><strong>CMake 已加入 <code>PATH</code>：</strong>在执行 Cargo 的同一终端运行 <code>cmake --version</code> 确认可用。</li>
      </ul>
    </section>
    <section class="doc-tabs__panel">
      <p>以下包已在 Ubuntu 24.04 验证（与 <code>script/install-linux.sh</code> 一致；其他发行版请安装对应的开发包）：</p>
      <pre><code class="language-bash">sudo apt update
sudo apt install -y gcc g++ clang libfontconfig-dev libwayland-dev \
  libwebkit2gtk-4.1-dev libxkbcommon-x11-dev libx11-xcb-dev \
  libssl-dev libzstd-dev libasound2-dev vulkan-validationlayers libvulkan1</code></pre>
      <p><code>libasound2-dev</code> 仅在启用 <code>speech</code> feature 时需要。打开窗口需运行在具备可用 Vulkan 显卡驱动的 Wayland 或 X11 图形会话中。</p>
    </section>
  </div>
</div>

## 2. 安装 Rust 与 Cargo

通过 [rustup](https://rust-lang.org/tools/install/) 安装 Rust（当前依赖图要求 **Rust 1.100 或更新版本**，因 `gpui-pre-macros` {{gpui_pre_version}} 使用了 `str::trim_prefix`）。

在准备构建应用的终端中验证：

```sh
rustc --version
cargo --version
```

Windows 用户请确认 `rustup show active-toolchain` 显示的是 `msvc` 目标。

## 3. 添加 `gpui-kit`

在项目的 `Cargo.toml` 的 `[dependencies]` 中加入一行依赖：

```toml
[dependencies]
gpui-kit = "{{gpui_kit_version}}"
```

这一个依赖会自动引入配套版本的 GPUI、`gpui-base`、`gpui-component` 与默认图标资源，无需单独声明 GPUI。代码中通过 `use gpui_kit::*;` 使用 GPUI，通过 `gpui_kit::component`、`gpui_kit::base`、`gpui_kit::assets` 与 `gpui_kit::platform` 访问各层。

- **新建自己的应用？** 直接进入 [Getting Started](./getting-started.md)。
- **已检出本仓库？** 在仓库根目录运行 `cargo run -p hello_world`（首次编译需要数分钟）。窗口会显示 “Hello, World!” 和 **Let's Go!** 按钮，点击后终端输出 `Clicked!`。

## 常见问题

| 现象 | 排查方法 |
| --- | --- |
| 找不到 `cargo` 或 `rustc` | 用 rustup 安装后打开新终端，再运行 `rustc --version`。 |
| 提示 Rust 版本不受支持（`E0658`） | 运行 `rustup update` 更新工具链（需 Rust 1.100+）。 |
| Windows 缺少 `link.exe` 或 Windows SDK | 安装 Visual Studio C++ workload，并切换到 `msvc` Rust 工具链。 |
| Linux 缺少 `pkg-config`、X11、Wayland、fontconfig 或 WebKit 头文件 | 安装上方 Ubuntu 开发包（缺少 `pkg-config` 时一并安装）或对应发行版的等价包。 |
| Linux 编译通过但不显示窗口 | 确认处于 Wayland 或 X11 图形会话且 Vulkan 驱动正常（仅装 `libvulkan1` 不含 GPU 驱动）。 |
| macOS 窗口打开但没有文字 | 仅影响直接依赖 GPUI 的项目（`gpui-kit` 已默认启用）。详见 [macOS 文字渲染：`font-kit`](./getting-started.md#macos-文字渲染font-kit)。 |
| Cargo 无法解析 `gpui-pre` 或 API 不匹配 | 只通过 `gpui-kit` 统一管理版本，不要单独覆盖某个 `gpui-pre-*` crate；在仓库中请保留已提交的 `Cargo.lock`。 |

## 提升开发模式运行性能

Debug 构建下，GPUI、布局与文字排布默认不做优化，`cargo run` 运行会偏卡顿。在根 `Cargo.toml` 中只优化框架依赖，同时让你的应用代码保持 Debug 模式：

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

:::note 优化的是运行速度，不是编译速度
该配置会显著提升开发期运行流畅度，但首次编译会稍长。不要把 `gpui-pre-macros` 等 proc-macro crate 加进去——它们只在编译期运行。
:::

## 可选配置

常规桌面开发无需以下配置；需要精简 Linux 依赖或切换渲染后端时再看即可。

### 仅使用 Wayland 的 Linux 构建

Linux 默认同时启用 Wayland 和 X11。如需去掉 `libxkbcommon-x11` 运行时依赖同时保留组件与图标：

```toml
gpui-kit = { version = "{{gpui_kit_version}}", default-features = false, features = ["component", "assets"] }
```

如果禁用默认特性后又需要 X11，把 `"x11"` 加回 `features` 即可。

### 可选的 GPUI Fast 后端

开启 `gpui-fast` 可在不改动业务导入的前提下，将渲染、布局与平台层切换为 [GPUI Fast](https://github.com/longbridge/gpui-fast)：

```toml
gpui-kit = { version = "{{gpui_kit_version}}", features = ["gpui-fast"] }
```

- 菜单、Popover、Tooltip 与下拉列表可在 macOS、Windows、Wayland 及带合成器的 X11 上自然超出窗口边界显示；Dialog、Sheet 与通知仍留在窗口内。
- 更多 feature 组合与对比运行方式见[使用 GPUI Fast](./getting-started.md#使用-gpui-fast)。

### 为什么依赖名是 `gpui-pre`

文档中的 **GPUI** 指 [Zed 的 GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui)。由于 Zed 未在 crates.io 定期发布 GPUI，GPUI Kit 锁定了一组以 `gpui-pre` 为包名发布的版本对齐快照（当前为 `{{gpui_pre_version}}`）。

`gpui-pre` 就是上游 GPUI，并非另一套渲染引擎。常规应用只需依赖 `gpui-kit`，无需直接引用 `gpui-pre`。crates.io 上出现更新的 `gpui-pre` 快照，并不代表当前 `gpui-kit` 版本已支持它；完整背景见 [FAQ](./faq.md)。
