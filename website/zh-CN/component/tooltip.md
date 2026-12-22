---
title: Tooltip
description: 在悬停或聚焦时显示提示信息，支持快捷键和自定义内容。
---

# Tooltip

Tooltip 用于在鼠标悬停或元素获得焦点时显示补充信息。它支持纯文本、自定义内容、快捷键信息以及多种触发方式，适合做解释说明、状态提示和操作说明。

## 移动端行为

iOS 和 Android 上会禁用由 GPUI Base overlay 管理的 tooltip。共享组件可以保留 tooltip 配置，但移动端操作仍应提供可见或可访问的标签。直接使用 GPUI `.tooltip()` 的调用（包括下方的基础 `div()` 示例）不经过此 overlay，因此不受该策略限制。集成方式请参阅[移动端](../docs/mobile.md)。

## 需要 Root

GPUI Kit 组件（Button、Switch、Checkbox、Radio 等）的 `tooltip(...)` 和 `managed_tooltip` 由窗口的 [`Root`](../docs/window.md) 绘制。如果窗口的根视图不是 `Root`，例如直接打开视图的测试窗口，这些 tooltip 永远不会出现，也不会有任何报错。请按 [Test](../docs/test.md) 中的做法用 `Root` 包裹视图。直接使用 GPUI `.tooltip()` 的调用不需要 `Root`。

## 导入

```rust
use gpui_kit::component::tooltip::Tooltip;
```

## 用法

### 纯文本 Tooltip

```rust
div()
    .child("Hover me")
    .id("basic-tooltip")
    .tooltip(|window, cx| {
        Tooltip::new("This is a helpful tooltip").build(window, cx)
    })
```

### 按钮 Tooltip

```rust
Button::new("save-btn")
    .label("Save")
    .tooltip("Save the current document")
```

### 携带快捷键信息

```rust
actions!(my_actions, [SaveDocument]);

Button::new("save-btn")
    .label("Save")
    .tooltip_with_action(
        "Save the current document",
        &SaveDocument,
        Some("MyContext")
    )
```

### 自定义内容 Tooltip

```rust
div()
    .child("Hover for rich content")
    .id("rich-tooltip")
    .tooltip(|window, cx| {
        Tooltip::element(|_, cx| {
            h_flex()
                .gap_x_1()
                .child(IconName::Info)
                .child(
                    div()
                        .child("Muted Text")
                        .text_color(cx.theme().muted_foreground)
                )
                .child(
                    div()
                        .child("Danger Text")
                        .text_color(cx.theme().danger)
                )
                .child(IconName::ArrowUp)
        })
        .build(window, cx)
    })
```

### 长内容换行

GPUI 按 min-content 尺寸布局 Tooltip，此时一段文本会按不换行的单行测量。只有布局已经确定了宽度，文本才会在这个宽度内换行。

使用 `Tooltip::new` 或 `Tooltip::element` 时，在 Tooltip 上设置 `max_w`。块级内容和纵向排列的内容会在其中换行，短内容保持自身宽度。在横向 flex 行中，要给文本所在的子项加上 `min_w_0()`，否则它会保持单行宽度，超出背景：

```rust
Tooltip::element(|_, _| {
    h_flex()
        .gap_x_1()
        .child(IconName::Info)
        .child(div().min_w_0().child("Shows every file changed since the last commit"))
})
.max_w(px(320.))
.build(window, cx)
```

不使用 `Tooltip`、自行编写的提示 view，需要先用 `w(...)` 给出确定宽度，文本才会换行。只设置 `max_w` 时，仅当 view 的根元素不是 flex 容器才有效；横向 flex 行中的文本同样需要 `min_w_0()`。若希望短文本保持紧凑，可以用测量出的文本宽度（`window.text_system().shape_line`）加上内边距作为宽度，再设置上限。

### 手动指定快捷键

```rust
div()
    .child("Custom keybinding")
    .id("custom-kb")
    .tooltip(|window, cx| {
        Tooltip::new("Delete item")
            .key_binding(Some(Kbd::new("Delete")))
            .build(window, cx)
    })
```

## 显示时机

组件自带的 Tooltip（例如通过 `Button::tooltip` 设置的）在指针停留于触发元素 500 ms 后出现。指针离开后，Tooltip 会再保留 300 ms 宽限期；在宽限期内移入另一个触发元素，会立即切换到它的 Tooltip，不再重新等待。

如需在整个应用中调整这两个时长，安装一次 `TooltipDefaults` 即可。已打开的窗口会在下一次悬停时使用新值。

```rust
use std::time::Duration;
use gpui_kit::component::tooltip::TooltipDefaults;

gpui_kit::init(cx);
TooltipDefaults::new()
    .with_show_delay(Duration::from_millis(300))
    .with_grace_period(Duration::from_millis(200))
    .install(cx);
```

单个触发元素可以用 `tooltip_show_delay` 覆盖显示延迟。延迟为零时，指针一移入就显示：

```rust
Button::new("help")
    .icon(IconName::Info)
    .tooltip("帮助")
    .tooltip_show_delay(Duration::ZERO)
```

宽限期由窗口内所有触发元素共享，不能按单个元素覆盖。直接调用 GPUI `.tooltip()` 的元素不受这些设置影响，请改用 GPUI 的 `.tooltip_show_delay()`。

## API 参考

### Tooltip

| 方法 | 说明 |
| --- | --- |
| `new(text)` | 创建文本型 Tooltip |
| `element(builder)` | 创建自定义内容 Tooltip |
| `action(action, context)` | 关联 action，显示对应快捷键信息 |
| `key_binding(kbd)` | 手动设置快捷键展示 |
| `build(window, cx)` | 构建并返回 Tooltip 视图 |

### 内置 Tooltip 方法

很多组件内置了 Tooltip 支持，常见形式包括：

| 方法 | 说明 |
| --- | --- |
| `tooltip(text)` | 添加简单文本提示 |
| `tooltip_with_action(text, action, context)` | 添加带快捷键的提示 |
| `tooltip_show_delay(duration)` | 覆盖该触发元素的显示延迟，见[显示时机](#显示时机) |
| `tooltip(closure)` | 使用构建器生成自定义提示 |

## 样式

Tooltip 默认会自动应用与主题匹配的样式：

- 背景：`theme.popover`
- 文字：`theme.popover_foreground`
- 边框：`theme.border`
- 阴影：中等投影
- 圆角：约 `6px`

也可以继续通过 `Styled` trait 自定义：

```rust
Tooltip::new("Custom styled tooltip")
    .bg(cx.theme().accent)
    .text_color(cx.theme().accent_foreground)
    .build(window, cx)
```

## 示例

### 工具栏提示

```rust
h_flex()
    .gap_1()
    .child(
        Button::new("new")
            .icon(IconName::Plus)
            .tooltip_with_action("Create new file", &NewFile, Some("Editor"))
    )
    .child(
        Button::new("save")
            .icon(IconName::Save)
            .tooltip_with_action("Save file", &SaveFile, Some("Editor"))
    )
```

### 表单说明

```rust
v_flex()
    .gap_4()
    .child(
        Input::new("email")
            .placeholder("Enter your email")
            .tooltip("We'll never share your email address")
    )
    .child(
        Input::new("password")
            .input_type(InputType::Password)
            .placeholder("Password")
            .tooltip("Must be at least 8 characters with special characters")
    )
```

## 最佳实践

- 提示文案应简短直接，不重复界面上已经明显存在的信息。
- Tooltip 适合做补充说明，不应用来承载关键流程信息。
- 图标按钮、缩写和危险操作尤其适合配套 Tooltip。
- 需要高频触发的 Tooltip 应尽量避免复杂内容，以减少渲染开销。
