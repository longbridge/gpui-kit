---
title: FAQ
description: GPUI Kit 与 Zed GPUI、gpui-pre 快照、GPUI Fast 配置以及直接依赖 GPUI 时的 macOS 文字渲染说明。
order: -13.5
---

# FAQ

## GPUI Kit 是 Zed GPUI 的 fork 吗？

不是。GPUI Kit 是构建在 GPUI（Zed Industries 的 UI 框架）之上的框架，提供
`gpui-base`、`gpui-component` 和 `gpui-shell`，不修改 GPUI 本身。GPUI Kit 由
Longbridge 开发，不是 Zed 官方项目。

## `gpui-pre-*` 包是什么？

它们是 Zed GPUI crate 的原样快照。由于 Zed 不定期向 crates.io 发布 GPUI，这些快照以
`gpui-pre` 名称发布。[Release GPUI](https://github.com/native-shell/publisher/blob/main/.github/workflows/gpui-pre.yml)
工作流每周从 Zed 仓库发布一次新快照，并保留 Zed 的许可证与声明。

GPUI Kit 固定使用其中一个快照作为默认后端（当前为 `{{gpui_pre_version}}`），所以
`gpui-pre` 只是上游 GPUI 的包名，不是另一个框架。常规应用只需依赖 `gpui-kit`，无需直接引用
`gpui-pre`；crates.io 上出现更新的 `gpui-pre` 快照，并不代表当前 `gpui-kit` 版本已支持它。

## GPUI Fast 是什么？和 GPUI Kit 有什么关系？

[GPUI Fast](https://github.com/longbridge/gpui-fast) 是一个独立的、专注性能的 GPUI fork，
定期同步上游。它是可替换的后端，不属于 GPUI Kit 的组件层。GPUI Kit 默认使用上游 GPUI，只有开启
`gpui-fast` feature 时才切换到 GPUI Fast，应用代码无需改动。

## 应该选哪个？

- 默认（`gpui-pre`，上游 GPUI）最贴近 Zed 的 GPUI，建议从它开始。
- 渲染性能重要时（例如大列表、表格），在自己的应用里实测后再开启 `gpui-fast`。
- 如果只需要渲染基础、想自己实现所有组件，可以直接依赖 GPUI，不用 GPUI Kit。

## 配置 GPUI Fast

在 `gpui-kit` 上开启 `gpui-fast` 即可将渲染、布局与平台层切换为 GPUI Fast，业务导入无需改动，也不需要 `[patch]`：

```toml
[dependencies]
gpui-kit = { version = "{{gpui_kit_version}}", features = ["gpui-fast"] }
```

- **浮层越界显示**：菜单、Popover、Tooltip 与下拉列表可在 macOS、Windows、Wayland 及带合成器的 X11 上自然超出窗口边界；Dialog、Sheet 与通知仍留在窗口内。
- **对比运行**：在仓库根目录可分别运行 `cargo run` 与 `cargo run --features gpui-fast` 对比两个后端。
- **跳过编译上游 GPUI**：设置 `default-features = false`，再显式开启 `gpui-fast` 和所需层（如 `component`、`assets`、`test-support`、`inspector`、`profiler`）。
- **Cargo feature 累加规则**：若 workspace 中其他 crate 启用了 `gpui-pre`，上游包仍会参与编译。不要把 `gpui-kit` 的 Fast 类型与直接依赖上游 GPUI 得到的类型混用。
- **单独依赖子 crate**：直接依赖 `gpui-base`、`gpui-component`、`gpui-kit-assets`、`gpui-fps`、`gpui-webview` 或 `gpui-shell` 时，也需开启各自的 `gpui-fast` feature（`gpui-kit-assets` 还需启用 `bundled` 才能使用 `Assets`、`AllAssets` 与 `icon_assets!`）。

## 直接依赖 GPUI 时的 macOS 文字渲染：`font-kit`

:::note 使用 `gpui-kit` 可直接跳过
`gpui-kit` 已默认启用 macOS 文字渲染。本节**仅适用于**不经过 `gpui-kit`、直接依赖 `gpui-pre` 的应用。
:::

直接依赖 GPUI 时，请在 `gpui-pre-platform` 上开启 `font-kit`（并保持两个快照版本一致），否则 macOS 窗口会打开但不显示文字：

```toml
[dependencies]
gpui = { package = "gpui-pre", version = "={{gpui_pre_version}}" }
gpui_platform = { package = "gpui-pre-platform", version = "={{gpui_pre_version}}", features = ["font-kit"] }
```

可在 macOS 运行 `cargo tree -e features -i gpui-pre-macos` 确认列表中包含 `font-kit`。不要把 `features = ["font-kit"]` 加到 `gpui` 或 `gpui-kit` 上，也不要在 `gpui-kit` 项目中加入上述配置。

## GPUI Kit 会合并回 Zed 的 GPUI 吗？

GPUI Kit 是构建在 GPUI 之上的独立项目，不是 Zed 的预备分支。GPUI Fast 跟随上游 GPUI，
但不承诺把 GPUI Kit 组件或 GPUI Fast 的改动合并进 Zed 的 GPUI。
