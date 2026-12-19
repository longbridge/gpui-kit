---
title: Dialog
description: 带焦点管理、遮罩、标题和关闭部件的可组合模态界面。
order: 11
---

# Dialog

带焦点管理、遮罩、标题和关闭部件的可组合模态界面。

和所有 GPUI Base 原语一样，Dialog 只提供行为和语义结构，不规定产品视觉语言。请使用 GPUI 样式并组合导出的部件，使其符合你的设计系统。

## 示例

原生示例和页面上方的 WASM 预览共用同一份实现：

```bash
cargo run -p gpui-base-examples -- dialog
```

## 导入

```rust
use gpui_kit::base::{Dialog, DialogBackdrop, DialogClose, DialogDescription, DialogPopup, DialogTitle, DialogTrigger};
```

## 结构与 API

示例组合上述公开类型。GPUI 的标准样式和事件 trait 负责表现，Base 类型负责交互结构。权威实现位于 [`components/dialog.rs`](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/showcase/components/dialog.rs)，原生与浏览器预览编译的是同一文件。

## 状态与事件

打开状态可以受控；触发器、关闭按钮与遮罩根据产品策略更新它。

受控状态应保存在父渲染类型或 GPUI entity 中；在回调中更新并调用 `cx.notify()`，不要在每次渲染时重建持久 entity。

`DialogHandle::open` 和 `DialogHandle::close` 在改变打开状态时，会同步调用已注册的 `on_open_change` 回调。如果回调需要更新调用方正在更新的同一个 entity，请用 `window.defer` 延后这次更新，以免触发 panic。

## 完整 Rust 示例

<<< ../../../../crates/base/examples/showcase/components/dialog.rs{rust}

## 可访问性

打开后管理焦点，关联标题与说明，并提供键盘可达的关闭方式。

## 注意事项

在支持的位置使用稳定元素 ID，并在消费端设计系统中验证焦点、悬停、按下、选中、禁用、减少动态效果和高对比度状态。
