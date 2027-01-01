---
title: Resizable
description: 用于用户可调分栏布局的面板组和调整手柄。
order: 23
---

# Resizable

用于用户可调分栏布局的面板组和调整手柄。

和所有 GPUI Base 原语一样，Resizable 只提供行为和语义结构，不规定产品视觉语言。请使用 GPUI 样式并组合导出的部件，使其符合你的设计系统。

## 示例

原生示例和页面上方的 WASM 预览共用同一份实现：

```bash
cargo run -p gpui-base-examples -- resizable
```

## 导入

```rust
use gpui_kit::base::{ResizablePanel, ResizablePanelGroup, ResizableState, h_resizable, resizable_panel};
```

## 结构与 API

示例组合上述公开类型。GPUI 的标准样式和事件 trait 负责表现，Base 类型负责交互结构。权威实现位于 [`components/resizable.rs`](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/showcase/components/resizable.rs)，原生与浏览器预览编译的是同一文件。

## 状态与事件

ResizableState 持久保存面板尺寸；拖动手柄时更新约束内的比例。容器改变大小时各面板保持比例，标记为 `fixed()` 的面板则保持自身尺寸。

受控状态应保存在父渲染类型或 GPUI entity 中；在回调中更新并调用 `cx.notify()`，不要在每次渲染时重建持久 entity。

## 手柄外观

手柄的命中带、光标和拖拽由 Base 负责，画在里面的东西归使用方。`ResizeHandleRenderer` 拿到的 `ResizeHandleContext` 带有轴向和一个 `ResizeHandleState`——`Idle`、`Hovered`、`Pressed` 或 `Dragging`。后两个状态由 Base 自己跟踪：拖拽开始后指针几乎立刻离开那条 9px 的命中带，GPUI 的 hover 在整段拖拽里大多是 false。

手柄持有键盘焦点时，焦点样式由 Base 画在上面，renderer 不需要处理。

renderer 返回 `None` 时保留 Base 自带的 1px 细线，因此只想改其中几个手柄时，不必把其余的一并重画。

## 独立手柄

`resize_handle(id, axis)` 为不属于任何面板组的边缘创建同一种手柄。拖拽通过手柄自带的 `on_drag` 设置，拖拽改变什么由调用方决定。手柄还实现了 `InteractiveElement` 和 `StatefulInteractiveElement`，`on_drag_move`、`on_hover`、`on_double_click` 等监听都按常规方式挂上去。`inside(HandleEdge)` 让命中带留在容器内；不调用时，命中带骑在边界上。

## 完整 Rust 示例

<<< ../../../../crates/base/examples/showcase/components/resizable.rs{rust}

## 可访问性

面板组中每个可以移动的手柄都是一个 Tab 停靠点。点击或拖动手柄不会移动焦点。

| 按键 | 操作 |
| --- | --- |
| <kbd>←</kbd> <kbd>→</kbd> | 将水平面板组的手柄移动 10px |
| <kbd>↑</kbd> <kbd>↓</kbd> | 将垂直面板组的手柄移动 10px |
| <kbd>Home</kbd> <kbd>End</kbd> | 将手柄移动到面板尺寸范围允许的最远处 |

按键调整尺寸的规则与拖动相同，手柄确实移动时调用一次 `on_resize`。辅助技术会看到一个分隔条，它的值是手柄距面板组起点的像素距离，并带有可移动的范围。

独立手柄不知道自己调整的是什么，因此键盘操作由调用方提供。请保留可用的面板最小尺寸。

## 注意事项

在支持的位置使用稳定元素 ID，并在消费端设计系统中验证焦点、悬停、按下、选中、禁用、减少动态效果和高对比度状态。
