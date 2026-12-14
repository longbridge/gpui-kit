---
title: Spinner
description: 显示旋转加载动画，用于反馈任务或异步操作的进行中状态。
---

# Spinner

Spinner 用于显示旋转中的加载动画，适合异步请求、处理中状态和其他需要即时反馈的场景。它支持自定义图标、颜色、尺寸以及内置旋转动画。

## 导入

```rust
use gpui_kit::component::spinner::Spinner;
```

## 用法

### 基础用法

```rust
Spinner::new()
```

### 自定义颜色

```rust
use gpui_kit::component::ActiveTheme;

Spinner::new()
    .color(cx.theme().blue)

Spinner::new()
    .color(cx.theme().green)

Spinner::new()
    .color(cx.theme().cyan)
```

### 不同尺寸

```rust
Spinner::new().xsmall()
Spinner::new().small()
Spinner::new()
Spinner::new().large()
Spinner::new().with_size(px(64.))
```

### 自定义图标

```rust
use gpui_kit::component::IconName;

Spinner::new()
    .icon(IconName::LoaderCircle)

Spinner::new()
    .icon(IconName::LoaderCircle)
    .large()
    .color(cx.theme().cyan)

Spinner::new()
    .icon(IconName::Loader)
    .color(cx.theme().primary)
```

## 可用图标

### 加载图标

- `Loader`，默认的线形旋转图标
- `LoaderCircle`，圆形加载图标

### 其他兼容图标

- 理论上可使用 `IconName` 中任意图标，但带旋转语义的图标效果最好

### 主题级加载指示器

为每个主题名称注册一次渲染函数，即可替换该主题的默认加载指示器，
包括 Button、Input、Marker 和 Attachment 内部的 Spinner。Spinner 在渲染时
选择当前主题的渲染函数，因此切换主题也会切换加载指示器；未注册的主题仍使用内置 Spinner。

```rust
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, ThemeRegistry,
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;

let name = cx.theme().theme_name().clone();
ThemeRegistry::global_mut(cx).set_loading_indicator(name, |indicator, _, _| {
    Spinner::new()
        .icon(IconName::LoaderCircle)
        .with_size(indicator.size())
        .when_some(indicator.color(), |spinner, color| spinner.color(color))
});
```

这个简短示例返回指定图标的 Spinner。回调也可以返回任意 `IntoElement`，
例如应用自己的 canvas 动画。每次使用都会创建新元素，回调收到所需的 `Size`
和可选颜色；`None` 表示继承文字颜色。自定义渲染函数负责自己的动画，必须尊重
减少动态效果设置，并可通过窗口和应用上下文读取当前主题等信息。

同一主题系列的浅色和深色配置应分别按名称注册。注册结果在主题文件重新加载后
仍然保留，也可以先注册再加载主题。同名注册会替换原来的渲染函数。
调用 registry 的 `remove_loading_indicator(name)` 可恢复内置 Spinner。
通过 `ThemeRegistry::global_mut(cx)` 修改后，主题观察器会刷新窗口。

显式指定的 `Spinner::icon`、`Spinner::ease` 和 `Button::loading_icon`
保留原来的表现。若回调返回 Spinner，必须显式指定图标或缓动函数，避免递归调用自身。
Skeleton 占位保持独立；进度指示器使用单独注册的主题 Renderer。

Spinner Story 的 “Theme indicator” 示例展示了动画自定义指示器和加载中的 Button
如何共用同一次注册。

## 动画

Spinner 内置旋转动画：

- 时长：`0.8` 秒
- 缓动：ease-in-out
- 循环：无限重复
- 变换：360 度旋转

## 尺寸参考

| 尺寸 | 方法 | 近似像素 |
| --- | --- | --- |
| 超小 | `.xsmall()` | ~12px |
| 小 | `.small()` | ~14px |
| 中 | 默认 | ~16px |
| 大 | `.large()` | ~24px |
| 自定义 | `.with_size(px(n))` | `n` px |

## 示例

### 加载状态

```rust
Spinner::new()

Spinner::new()
    .color(cx.theme().blue)

Spinner::new()
    .large()
    .color(cx.theme().primary)
```

### 不同加载图标

```rust
Spinner::new()
    .color(cx.theme().muted_foreground)

Spinner::new()
    .icon(IconName::LoaderCircle)
    .color(cx.theme().blue)

Spinner::new()
    .icon(IconName::LoaderCircle)
    .large()
    .color(cx.theme().green)
```

### 状态型 Spinner

```rust
Spinner::new()
    .small()
    .color(cx.theme().muted_foreground)

Spinner::new()
    .icon(IconName::LoaderCircle)
    .color(cx.theme().blue)

Spinner::new()
    .icon(IconName::LoaderCircle)
    .color(cx.theme().green)
```

### 在界面组件中使用

```rust
Button::new("submit-btn")
    .loading(true)
    .icon(
        Spinner::new()
            .small()
            .color(cx.theme().primary_foreground)
    )
    .label("Loading...")

// 在卡片头部
div()
    .flex()
    .items_center()
    .gap_2()
    .child("Processing...")
    .child(
        Spinner::new()
            .small()
            .color(cx.theme().muted_foreground)
    )
```

## 性能说明

- 动画基于 transform，性能开销较低
- 多个 Spinner 可共享相同动画节奏
- 组件本身较轻，适合频繁更新的界面
- 大量同时显示时，优先使用更小尺寸

## 常见模式

### 条件加载

```rust
.when(is_loading, |this| {
    this.child(
        Spinner::new()
            .small()
            .color(cx.theme().muted_foreground)
    )
})
```

### 文字配合加载图标

```rust
h_flex()
    .items_center()
    .gap_2()
    .child(
        Spinner::new()
            .small()
            .color(cx.theme().primary)
    )
    .child("Loading data...")
```

## 三种独立的主题 Renderer

主题可以分别注册 `set_loading_indicator`、`set_progress_indicator` 和
`set_refresh_indicator`，每种都可通过对应的 `remove_*_indicator` 恢复默认外观。
只注册一种不会改变另外两种。每个浅色、深色主题名称都需要分别注册。

- `Spinner` 使用 loading Renderer，现有组件中的默认 Spinner 也会自动使用它。
- `progress::Progress` 和 `progress::ProgressCircle` 共用 progress Renderer。
  `ProgressIndicatorContext::variant()` 区分 `Bar` 和 `Compact`；`value()` 是
  `Some(0.0..=100.0)` 的实际百分比，`None` 表示不确定进度。
- `spinner::RefreshIndicator::new()` 使用 refresh Renderer；未注册时旋转内置
  Refresh 图标。普通 Refresh 图标本身不会自动触发此 Renderer。

Progress 组件继续负责稳定 ID、布局、子元素、无障碍名称和数值。Renderer 返回填满
已分配区域的图形，通过 `size()` 读取紧凑视图的边长或进度条的高度，`color()` 读取
有效颜色，`is_rtl()` 读取进度条方向。主题可以使用一个支持多种模式的组件，或为各
Renderer 提供独立组件。动画和减少动态效果策略由 Renderer 负责；真实进度更新必须
始终可见。不应在 Renderer 中递归返回同一主题组件。

Skeleton 不使用这些 Renderer。Spinner 的显式 icon/easing 和 Button 的显式加载图标
继续保留各自的外观。
