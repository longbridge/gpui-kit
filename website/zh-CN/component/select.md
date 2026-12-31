---
title: Select
description: 通过按钮触发的选项选择组件。
---

# Select

:::info
在 `<= 0.3.x` 中，这个组件的名字是 `Dropdown`。

现在已经改名为 `Select`，以便更准确地表达它的用途。
:::

Select 允许用户从一组选项中选择一个值。

它支持搜索、分组、自定义渲染和多种状态，并内建键盘导航和可访问性支持。

:::tip
如需自定义触发器渲染或多选功能，请参阅 [Combobox](combobox)。
:::

## 导入

```rust
use gpui_kit::component::select::{
    Select, SelectState, SelectItem, SelectDelegate,
    SelectEvent, SearchableVec, SelectGroup
};
```

## 用法

### 基础用法

`SelectState` 的第一个类型参数表示状态中的选项集合，这些选项需要实现 [SelectItem] trait。

框架已经为 `String`、`SharedString` 和 `&'static str` 提供了默认实现。

```rust
let state = cx.new(|cx| {
    SelectState::new(
        vec!["Apple", "Orange", "Banana"],
        Some(IndexPath::default()),
        window,
        cx,
    )
});

Select::new(&state)
```

### Placeholder

```rust
let state = cx.new(|cx| {
    SelectState::new(
        vec!["Rust", "Go", "JavaScript"],
        None,
        window,
        cx,
    )
});

Select::new(&state)
    .placeholder("Select a language...")
```

### 可访问性

给控件一个不随选中项变化的名称：

```rust
Select::new(&state)
    .accessibility_label("Programming language")
    .placeholder("Choose a language")
```

可访问值取自已提交选项的 `title()` 以及 `title_prefix`。自定义的 `display_title()`
仍然只用于视觉呈现。搜索不会改变这个已提交的值。未选中时，可访问值使用 placeholder。
启用状态的控件会暴露可访问的激活操作，用于打开或关闭弹层。

### 可搜索

启用 `searchable(true)` 后，下拉菜单中会出现搜索能力：

```rust
let fruits = SearchableVec::new(vec![
    "Apple", "Orange", "Banana", "Grape", "Pineapple",
]);

let state = cx.new(|cx| {
    SelectState::new(fruits, None, window, cx).searchable(true)
});

Select::new(&state)
    .icon(IconName::Search)
```

设置 `.highlight_matches(true)` 可高亮每一行中与搜索词匹配的部分（默认关闭）。行通过 `SelectItem::render_highlighted` 渲染；自定义行的选项需同时重写它和 `render`。

### 自定义 SelectItem

如果你希望选项携带更复杂的数据结构，或者希望 `selected_value` 返回自定义类型，可以自己实现 `SelectItem`。

同时也可以通过重写 `matches` 定制搜索逻辑。

```rust
#[derive(Debug, Clone)]
struct Country {
    name: SharedString,
    code: SharedString,
}

impl SelectItem for Country {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn display_title(&self) -> Option<gpui_kit::AnyElement> {
        Some(format!("{} ({})", self.name, self.code).into_any_element())
    }

    fn value(&self) -> &Self::Value {
        &self.code
    }

    fn matches(&self, query: &str) -> bool {
        self.name.to_lowercase().contains(&query.to_lowercase()) ||
        self.code.to_lowercase().contains(&query.to_lowercase())
    }
}
```

### 分组

```rust
let mut grouped_items = SearchableVec::new(vec![]);

grouped_items.push(
    SelectGroup::new("A")
        .items(vec![
            Country { name: "Australia".into(), code: "AU".into() },
            Country { name: "Austria".into(), code: "AT".into() },
        ])
);
grouped_items.push(
    SelectGroup::new("B")
        .items(vec![
            Country { name: "Brazil".into(), code: "BR".into() },
            Country { name: "Belgium".into(), code: "BE".into() },
        ])
);

let state = cx.new(|cx| {
    SelectState::new(grouped_items, None, window, cx)
});

Select::new(&state)
```

### 尺寸

```rust
Select::new(&state).large()
Select::new(&state)
Select::new(&state).small()
```

### 禁用态

```rust
Select::new(&state).disabled(true)
```

### 可清空

```rust
Select::new(&state)
    .cleanable(true)
```

### 自定义外观

```rust
Select::new(&state)
    .w(px(320.))
    .menu_width(px(400.))
    .menu_max_h(rems(10.))
    .appearance(false)
    .title_prefix("Country: ")
```

### 不等高选项

```rust
use gpui_kit::prelude::FluentBuilder as _;

#[derive(Clone)]
struct SaveLocation {
    name: SharedString,
    detail: Option<SharedString>,
}

impl SelectItem for SaveLocation {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.name
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        v_flex()
            .child(self.name.clone())
            .when_some(self.detail.clone(), |this, detail| this.child(detail))
    }
}

Select::new(&state).variable_item_height(true)
```

默认情况下，所有选项都使用第一项的高度。设置 `variable_item_height(true)` 后，每个选项的高度由自身内容决定，适合有的选项带说明或进度条、有的只有名称的情况。超出菜单宽度的文字也会换行，不再截断。

菜单打开、搜索完成，以及选项数据、选中项或菜单宽度变化时，会重新测量选项。可见的选项先测量，其余在随后几帧内分批完成，因此长列表打开时不会卡顿，只是全部测完前滚动条可能会略有调整。

如果选项内容依赖选项数据之外的状态，请在该状态变化时调用 `set_items`，让已打开的菜单重新测量。此时即使搜索框中有文字，也会显示全部选项。

菜单宽度请使用像素或 rem，或保持自动；相对的 `menu_width` 无法用于测量选项。

### 空状态

```rust
let state = cx.new(|cx| {
    SelectState::new(Vec::<SharedString>::new(), None, window, cx)
});

Select::new(&state)
    .empty(
        h_flex()
            .h_24()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child("No options available")
    )
```

### 事件

```rust
cx.subscribe_in(&state, window, |view, state, event, window, cx| {
    match event {
        SelectEvent::Confirm(value) => {
            if let Some(selected_value) = value {
                println!("Selected: {:?}", selected_value);
            } else {
                println!("Selection cleared");
            }
        }
    }
});
```

### 更新选中项和数据

```rust
state.update(cx, |state, cx| {
    state.set_selected_index(Some(IndexPath::default().row(2)), window, cx);
});

state.update(cx, |state, cx| {
    state.set_selected_value(&"US".into(), window, cx);
});

let current_value = state.read(cx).selected_value();
```

更新选项列表：

```rust
state.update(cx, |state, cx| {
    let new_items = vec!["New Option 1".into(), "New Option 2".into()];
    state.set_items(new_items, window, cx);
});
```

### 滚动回弹

```rust
Select::new(&state).scroll_bounce(true)
```

开启 `scroll_bounce(true)` 后，下拉列表在精细像素滚动（例如 macOS 上的触控板或 Magic Mouse）到达两端时越过边缘并弹回，行为与 [List](./list.md#滚动回弹) 一致。iOS、Android 和 macOS 默认开启（与系统自带的滚动视图一致），其他平台默认关闭。

## 示例

### 语言选择器

```rust
let languages = SearchableVec::new(vec![
    "Rust".into(),
    "TypeScript".into(),
    "Go".into(),
    "Python".into(),
    "JavaScript".into(),
]);

let state = cx.new(|cx| {
    SelectState::new(languages, None, window, cx)
});

Select::new(&state)
    .placeholder("Select language...")
    .title_prefix("Language: ")
```

### 与 Input 组合

```rust
h_flex()
    .border_1()
    .border_color(cx.theme().input)
    .rounded(cx.theme().radius_lg)
    .w_full()
    .gap_1()
    .child(
        div().w(px(140.)).child(
            Select::new(&country_state)
                .appearance(false)
                .py_2()
                .pl_3()
        )
    )
    .child(Separator::vertical())
    .child(
        div().flex_1().child(
            Input::new(&phone_input)
                .appearance(false)
                .placeholder("Phone number")
                .pr_3()
                .py_2()
        )
    )
```

## 键盘快捷键

| 按键 | 行为 |
| --- | --- |
| `Tab` | 聚焦到 Select |
| `Enter` | 打开菜单或确认当前项 |
| `Up/Down` | 在选项间移动 |
| `Escape` | 关闭菜单 |
| `Space` | 打开菜单或确认当前项 |
| 字母 | 按标签高亮下一个选项 |

菜单打开时，输入一个字母会高亮下一个以该字母开头的选项，再次输入同一个字母则继续移到后一个匹配项。间隔不到一秒的连续输入会组成前缀。匹配不区分大小写，并跳过禁用的选项。在[可搜索](#可搜索)的 Select 中，字母会输入到搜索框。

## 主题

Select 会使用当前主题中的这些 token：

- `background` - 输入区域背景
- `input` - 边框颜色
- `foreground` - 文本颜色
- `muted_foreground` - placeholder 与禁用态文字
- `accent` - 当前项背景
- `accent_foreground` - 当前项文字
- `border` - 菜单边框
- `radius` - 圆角

[SelectItem]: https://docs.rs/gpui-component/latest/gpui_component/select/trait.SelectItem.html
