---
title: PropertyGrid
description: 在侧边栏中按组查看和编辑所选对象的属性。
---

# PropertyGrid

PropertyGrid 适合用作随选中对象更新的属性面板，例如编辑器中的图层面板。每行将标签与编辑器或只读值对齐，组标题跨越两列。

## 用法

```rust
use gpui_kit::component::{
    input::Input,
    property_grid::PropertyGrid,
};
use gpui_kit::{div, rems, ParentElement, Styled};

PropertyGrid::new("layer-properties")
    .h(rems(24.))
    .label_width(rems(7.))
    .section("图层")
    .property("名称", Input::new(&name).aria_label("名称"))
    .section("几何")
    .property("尺寸", div().child("1920 × 1080"))
```

示例中的 `name` 是所选图层的 `Entity<InputState>`。父视图负责管理选中对象及其编辑器。如果可见标签由属性行提供，请为编辑器设置可访问名称。

将面板放进高度有限的区域即可滚动。颜色取自当前主题，外层还可以通过 GPUI 的 `Styled` 方法调整。
