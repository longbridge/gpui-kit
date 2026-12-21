---
title: Slider
description: 轨道、已选区和滑块可独立设置样式的状态驱动范围输入。
order: 27
---

# Slider

轨道、已选区和滑块可独立设置样式的状态驱动范围输入。

和所有 GPUI Base 原语一样，Slider 只提供行为和语义结构，不规定产品视觉语言。请使用 GPUI 样式并组合导出的部件，使其符合你的设计系统。

## 示例

原生示例和页面上方的 WASM 预览共用同一份实现：

```bash
cargo run -p gpui-base-examples -- slider
```

## 导入

```rust
use gpui_kit::base::{Slider, SliderState};
```

## 结构与 API

示例组合上述公开类型。GPUI 的标准样式和事件 trait 负责表现，Base 类型负责交互结构。权威实现位于 [`components/slider.rs`](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/showcase/components/slider.rs)，原生与浏览器预览编译的是同一文件。

## 状态与事件

SliderState 持久保存值和范围，拖动及键盘操作更新它。

受控状态应保存在父渲染类型或 GPUI entity 中；在回调中更新并调用 `cx.notify()`，不要在每次渲染时重建持久 entity。

## 完整 Rust 示例

<<< ../../../../crates/base/examples/showcase/components/slider.rs{rust}

## 可访问性

Slider 暴露当前值、范围、步长和方向，并处理无障碍 Increment、Decrement 和 SetValue 操作。SetValue 把对外报告的滑块（范围模式下是终点滑块）移到请求的值，并遵守步长和范围限制。用 `.accessibility_label(...)` 设置名称；这不会添加可见标签。

用 `.track_focus(...)` 给它一个焦点句柄后，就可以用键盘调节：方向键让终点滑块移动一步，Page Up 和 Page Down 移动十步，Home 和 End 移到滑块两端。每一步都会先发出 `Change`，再发出 `Release`。

```rust
Slider::new(&slider_state)
    .accessibility_label("Corner radius")
```

## 注意事项

在支持的位置使用稳定元素 ID，并在消费端设计系统中验证焦点、悬停、按下、选中、禁用、减少动态效果和高对比度状态。
