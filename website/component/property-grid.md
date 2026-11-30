---
title: PropertyGrid
description: Edit grouped properties of a selected object in a sidebar.
---

# PropertyGrid

Use PropertyGrid for an inspector that follows the selected object, such as a layer in an editor. Each row aligns a label with an editor or a read-only value. Section headings span both columns.

## Usage

```rust
use gpui_kit::component::{
    input::Input,
    property_grid::PropertyGrid,
};
use gpui_kit::{div, rems, ParentElement, Styled};

PropertyGrid::new("layer-properties")
    .h(rems(24.))
    .label_width(rems(7.))
    .section("Layer")
    .property("Name", Input::new(&name).aria_label("Name"))
    .section("Geometry")
    .property("Dimensions", div().child("1920 × 1080"))
```

In this example, `name` is the selected layer's `Entity<InputState>`. The parent view owns the selected object and its editors. Give an editor its own accessible name when the row supplies the visible label.

Place the grid in a height-constrained pane to enable scrolling. Its colors follow the active theme, and the outer element accepts GPUI's `Styled` methods.
