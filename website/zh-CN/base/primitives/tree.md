---
title: Tree
description: 显式管理展开与选择状态的虚拟化层级列表。
order: 35
---

# Tree

显式管理展开与选择状态的虚拟化层级列表。

和所有 GPUI Base 原语一样，Tree 只提供行为和语义结构，不规定产品视觉语言。请使用 GPUI 样式并组合导出的部件，使其符合你的设计系统。

## 示例

原生示例和页面上方的 WASM 预览共用同一份实现：

```bash
cargo run -p gpui-base-examples -- tree
```

## 导入

```rust
use gpui_kit::base::{Tree, TreeItem, TreeState};
```

## 结构与 API

示例组合上述公开类型。GPUI 的标准样式和事件 trait 负责表现，Base 类型负责交互结构。权威实现位于 [`components/tree.rs`](https://github.com/longbridge/gpui-kit/blob/main/crates/base/examples/showcase/components/tree.rs)，原生与浏览器预览编译的是同一文件。

## 状态与事件

TreeState 保存展开、选择和虚拟滚动状态；稳定节点 ID 用于跨渲染保留身份。

`TreeState::multiple(true)` 允许同时选中多个节点；选择变化时，`selection_events()` 返回的实体会发出 `SelectionChange`。操作方式和 API 见[多选](../../component/tree.md#多选)。

受控状态应保存在父渲染类型或 GPUI entity 中；在回调中更新并调用 `cx.notify()`，不要在每次渲染时重建持久 entity。

## 完整 Rust 示例

<<< ../../../../crates/base/examples/showcase/components/tree.rs{rust}

## 可访问性

暴露层级、展开与选中状态，并保留方向键、Home/End 和类型导航。

## 注意事项

在支持的位置使用稳定元素 ID，并在消费端设计系统中验证焦点、悬停、按下、选中、禁用、减少动态效果和高对比度状态。
