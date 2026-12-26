---
title: Toggle
description: 以按钮形态表示开关或选中状态的切换组件。
---

# Toggle

Toggle 是一种按钮式的二元切换组件，用于表示选中 / 未选中、开启 / 关闭等状态。与传统 Switch 不同，Toggle 更像可按下或弹起的按钮，适合工具栏、筛选器和多选项场景。

## 导入

```rust
use gpui_kit::component::button::{Toggle, ToggleGroup};
```

## 用法

### 基础 Toggle

```rust
Toggle::new("toggle1")
    .label("Toggle me")
    .checked(false)
    .on_click(|checked, _, _| {
        println!("Toggle is now: {}", checked);
    })
```

`on_click` 回调接收的是切换后的新状态。

### 图标 Toggle

```rust
use gpui_kit::component::IconName;

Toggle::new("toggle2")
    .icon(IconName::Eye)
    .checked(true)
    .on_click(|checked, _, _| {
        println!("Visibility: {}", if *checked { "shown" } else { "hidden" });
    })
```

### 受控 Toggle

```rust
struct MyView {
    is_active: bool,
}

impl Render for MyView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Toggle::new("active")
            .label("Active")
            .checked(self.is_active)
            .on_click(cx.listener(|view, checked, _, cx| {
                view.is_active = *checked;
                cx.notify();
            }))
    }
}
```

### 样式变体

```rust
Toggle::new("ghost-toggle")
    .ghost()
    .label("Ghost")

Toggle::new("outline-toggle")
    .outline()
    .label("Outline")
```

### 不同尺寸

```rust
Toggle::new("xs-toggle")
    .icon(IconName::Star)
    .xsmall()

Toggle::new("small-toggle")
    .label("Small")
    .small()

Toggle::new("medium-toggle")
    .label("Medium")

Toggle::new("large-toggle")
    .label("Large")
    .large()
```

### 禁用状态

```rust
Toggle::new("disabled-toggle")
    .label("Disabled")
    .disabled(true)
    .checked(false)

Toggle::new("disabled-checked-toggle")
    .label("Selected (Disabled)")
    .disabled(true)
    .checked(true)
```

## Toggle 与 Switch 的区别

| 特性 | Toggle | Switch |
| --- | --- | --- |
| 外观 | 按钮式，可按下 / 弹起 | 传统滑块式开关 |
| 场景 | 工具栏、筛选器、二元选择 | 设置项、偏好项、开关状态 |
| 状态表达 | 背景和按压感变化 | 滑块位置变化 |
| 分组能力 | 支持 `ToggleGroup` | 主要单独使用 |

## 与 ToggleGroup 配合使用

### 基础分组

```rust
ToggleGroup::new("filter-group")
    .child(Toggle::new(0).icon(IconName::Bell))
    .child(Toggle::new(1).icon(IconName::Bot))
    .child(Toggle::new(2).icon(IconName::Inbox))
    .child(Toggle::new(3).label("Other"))
    .on_click(|checkeds, _, _| {
        println!("Selected toggles: {:?}", checkeds);
    })
```

### 受控分组

```rust
struct FilterView {
    notifications: bool,
    bots: bool,
    inbox: bool,
    other: bool,
}

impl Render for FilterView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ToggleGroup::new("filters")
            .child(Toggle::new(0).icon(IconName::Bell).checked(self.notifications))
            .child(Toggle::new(1).icon(IconName::Bot).checked(self.bots))
            .child(Toggle::new(2).icon(IconName::Inbox).checked(self.inbox))
            .child(Toggle::new(3).label("Other").checked(self.other))
            .on_click(cx.listener(|view, checkeds, _, cx| {
                view.notifications = checkeds[0];
                view.bots = checkeds[1];
                view.inbox = checkeds[2];
                view.other = checkeds[3];
                cx.notify();
            }))
    }
}
```

### 分段样式 ToggleGroup

使用 `segmented()` 可以把一组 Toggle 渲染成贴合的分段控件。这个样式只影响外观：
`on_click` 仍然会收到每一项最新状态组成的 `Vec<bool>`，除非同时开启
[单选模式](#单选模式)，否则每一项都独立切换。

```rust
ToggleGroup::new("formatting")
    .segmented()
    .outline()
    .child(Toggle::new(0).label("Bold").checked(self.bold))
    .child(Toggle::new(1).label("Italic").checked(self.italic))
    .child(Toggle::new(2).label("Code").checked(self.code))
    .on_click(cx.listener(|view, states, _, cx| {
        view.bold = states[0];
        view.italic = states[1];
        view.code = states[2];
        cx.notify();
    }))
```

分段样式默认使用 `0px` 间距，相邻项会共享一个连续边框。需要保留间距时可以传入
非零 `gap`：

```rust
use gpui_kit::px;

ToggleGroup::new("quick-actions")
    .segmented()
    .outline()
    .gap(px(8.))
    .small()
    .child(Toggle::new(0).label("Star"))
    .child(Toggle::new(1).label("Watch"))
    .child(Toggle::new(2).label("Pin"))
```

### 单选模式

当一组 Toggle 表示的是"从中选一个"而不是多个独立开关时，调用 `single()`。
点击未选中的项会选中它并清除其他项；再次点击已选中的项会取消选中，所以分组也可以
处于无选中状态。`on_click` 仍然会收到每一项最新状态组成的 `Vec<bool>`，其中最多
只有一项为 `true`。

```rust
struct ReportView {
    period: Option<usize>,
}

impl Render for ReportView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ToggleGroup::new("period")
            .single()
            .segmented()
            .outline()
            .child(Toggle::new(0).label("Day").checked(self.period == Some(0)))
            .child(Toggle::new(1).label("Week").checked(self.period == Some(1)))
            .child(Toggle::new(2).label("Month").checked(self.period == Some(2)))
            .on_click(cx.listener(|view, states, _, cx| {
                view.period = states.iter().position(|checked| *checked);
                cx.notify();
            }))
    }
}
```

分组不会自行纠正多项同时 `checked(true)` 的状态，请在视图状态中保证最多只有一项选中。

### 为分组命名

屏幕阅读器会把分组读作工具栏，并按标签读出每个开关。为分组设置一个名称，说明这些开关的用途：

```rust
ToggleGroup::new("days")
    .accessibility_label("Working days")
    .child(Toggle::new(0).label("Mon"))
    .child(Toggle::new(1).label("Tue"))
```

## 键盘操作

`ToggleGroup` 只占一个 Tab 焦点位置：按 `Tab` 进入时落在第一个选中的 Toggle 上（没有选中项时落在第一个可用的 Toggle 上），再按一次 `Tab` 离开。

| 按键 | 作用 |
| --- | --- |
| `Left` / `Right` | 焦点移到上一个 / 下一个可用的 Toggle，到两端后循环。从右到左布局中，下一个 Toggle 在左侧。 |
| `Home` / `End` | 焦点移到第一个 / 最后一个可用的 Toggle。 |
| `Enter` / `Space` | 切换当前焦点所在的 Toggle，效果与点击相同。 |

移动焦点不会改变任何 Toggle 的选中状态。禁用的 Toggle 会被跳过。

放在 [Toolbar](./toolbar.md) 中时，方向键由工具栏处理：焦点依次经过组内的每个 Toggle，再移到下一个控件；每个 Toggle 也和工具栏的其他控件一样，各占一个 Tab 焦点位置。

## 最佳实践

1. 需要按钮式反馈时优先使用 Toggle，而不是 Switch。
2. 一组相关选项应使用 `ToggleGroup` 统一管理。
3. 图标型 Toggle 最好补充 tooltip 或可访问标签。
4. Toggle 状态应与实际业务状态保持同步，避免视觉与数据不一致。
