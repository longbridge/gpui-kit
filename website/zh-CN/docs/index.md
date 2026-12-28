---
title: GPUI Kit
description: 基于 GPUI 构建原生桌面应用的 Rust 框架，内置无样式原语、75+ 带样式组件与可选的 JavaScript 扩展宿主。
---

# GPUI Kit

GPUI Kit 是一个基于 GPUI 的 Rust 原生桌面应用框架，支持 macOS、Windows 和 Linux。只需添加 `gpui-kit` 一个依赖，即可同时获得 GPUI、无样式交互原语、75+ 带样式组件与默认图标。

## 从哪里开始

- **刚接触 GPUI Kit？** 先在[安装](./installation.md)配置平台工具，再跟着 [Getting Started](./getting-started.md) 跑通第一个窗口。
- **直接选控件？** 浏览 [GPUI Component 组件目录](../component/index.md)，查看按钮、输入框、表格、代码编辑器与 Dock 布局。
- **自建设计系统？** 使用 [GPUI Base](../base/index.md) 的无样式行为原语与浮层基础设施。
- **需要 JavaScript 扩展？** 查阅 [GPUI Shell](../shell/index.md)，以按能力授权的方式在 Rust 宿主中接入脚本扩展。

## 架构一览

普通桌面应用只需依赖 `gpui-kit`；需要承载 JavaScript 扩展时再单独加入 `gpui-shell`。

| Crate | 定位 | 使用场景 |
| --- | --- | --- |
| `gpui-kit` | 应用统一入口（`use gpui_kit::*;`） | 应用默认依赖，整合 GPUI、Base、Component 与默认图标 |
| `gpui-component` | 75+ 带样式组件、主题、数据表格、Dock 与代码编辑器 | 快速构建风格统一的 macOS/Windows 原生桌面界面 |
| `gpui-base` | 无样式行为、Focus、浮层、虚拟列表、动效与语义 token | 复用交互与基础设施，在其上自建视觉体系 |
| `gpui-shell` | 沙箱化 JavaScript 扩展宿主 | 可选运行时，为应用提供受控插件能力 |
| `gpui` | 底层渲染、布局、Entity 与窗口运行时 | 由 `gpui-kit` 重导出并锁定配套上游版本（详见 [FAQ](./faq.md)） |

## 推荐学习路径

顺着左侧边栏自上而下阅读即可，每一组都承接前一组的概念：

1. **快速开始**：完成[安装](./installation.md)与 [Getting Started](./getting-started.md)，跑起第一个可交互窗口。
2. **核心概念**：理解 [Entity](./entity.md)、[Context](./context.md)、[Render](./render.md)、[RenderOnce](./render-once.md) 与 [Window](./window.md) 如何管理状态与重绘。
3. **交互与异步**：串联键盘 [Focus](./focus.md)、[Action](./action.md)、[KeyBinding](./keybinding.md)、[Event](./event.md) 与异步 [Task](./task.md)。
4. **布局、样式与绘制**：用 [Style](./style.md) 编写样式，或通过 [Element](./element.md)、[Paint](./paint.md) 与 [Animation](./animation.md) 绘制自定义控件。
5. **测试与发布**：用[无障碍](./accessibility.md)与[测试](./test.md)验证交互，用 [FPS Monitor](./fps.md) 观察帧耗时，再用[打包发布](./packaging.md)分发应用。

跑通第一个窗口后，建议阅读[设计指南](./design-guides.md)与[编码指南](./coding-guides.md)，掌握桌面交互规范与状态所有权约定。

## 核心能力

- **75+ 组件与原语**：覆盖表单、导航、浮层、菜单、数据表格、树形视图、图表、Markdown/HTML 渲染与 Dock 布局。
- **大规模数据与编辑**：虚拟化列表与数据表格支持数十万行数据；代码编辑器支持 20 万行文件、Tree-sitter 语法高亮与 LSP 诊断。
- **原生体验与无障碍**：参考 macOS 与 Windows 原生控件习惯，交互层内置 AccessKit 角色、状态与键盘导航。
- **无头 UI 集成测试**：在自动化测试中驱动真实鼠标、键盘、Focus、布局与无障碍树。
- **高刷新率与类型化动效**：当整帧负载落在约 8.3 ms 预算内时可面向 120 Hz 显示器运行（见 [FPS Monitor](./fps.md#120-hz-是帧预算不是刷新承诺)），并配套零分配稳态采样的 [GPUI Base Motion](../base/motion.md)。
- **跨平台**：一份 Rust 代码覆盖 macOS、Windows 与 Linux，并可通过 [WebAssembly](./webassembly.md) 在浏览器中运行。

## 成熟度

GPUI Kit 的桌面组件已用于 macOS、Windows 与 Linux 上的生产应用。同一套组件也可以在浏览器中运行，平台差异见 [WebAssembly](./webassembly.md)。稳定主路径之外的能力会在页面标题下方标注成熟度；未标注的页面默认为**稳定**。

| 标注 | 含义 |
| --- | --- |
| **稳定** | 已用于 macOS、Windows 与 Linux 上的生产桌面应用。 |
| **预览** | 可以使用且有文档；API 与边界行为在后续版本中仍可能调整。 |
| **实验性** | 可以运行但存在已知缺口；正式依赖前请结合业务验证。 |
| **依赖平台** | 可用性或行为因操作系统或目标平台而异，具体差异见对应页面。 |

## 社区与许可

- [GitHub 仓库](https://github.com/longbridge/gpui-kit)
- [问题反馈](https://github.com/longbridge/gpui-kit/issues)
- [贡献指南](https://github.com/longbridge/gpui-kit/blob/main/CONTRIBUTING.md)
- [FAQ](./faq.md) — 了解 GPUI Kit 与 Zed GPUI、`gpui-pre`、GPUI Fast 的关系

采用 Apache-2.0 许可证。
