---
title: Tabs
description: 将内容拆分为多个标签面板并逐个切换显示的组件。
---

# Tabs

Tabs 用于把内容组织成多个独立分区，一次只显示一个标签面板。它支持多种外观、尺寸、导航控制，以及前后缀元素、滚动和菜单等交互能力。

## 导入

```rust
use gpui_kit::component::tab::{Tab, TabBar};
```

## 用法

### 基础 Tabs

```rust
TabBar::new("tabs")
    .selected_index(0)
    .on_click(|selected_index, _, _| {
        println!("Tab {} selected", selected_index);
    })
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Settings"))
```

### 标签样式

#### 默认样式

```rust
TabBar::new("default-tabs")
    .selected_index(0)
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Documents"))
```

#### Underline

```rust
TabBar::new("underline-tabs")
    .underline()
    .selected_index(0)
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Documents"))
```

#### Pill

```rust
TabBar::new("pill-tabs")
    .pill()
    .selected_index(0)
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Documents"))
```

#### Outline

```rust
TabBar::new("outline-tabs")
    .outline()
    .selected_index(0)
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Documents"))
```

#### Segmented

```rust
use gpui_kit::component::IconName;

TabBar::new("segmented-tabs")
    .segmented()
    .selected_index(0)
    .child(IconName::Bot)
    .child(IconName::Calendar)
    .child(IconName::Map)
    .children(vec!["Settings", "About"])
```

#### Folder

形似文件夹索引签的标签，常见于网页浏览器：选中的标签从标签栏中升起，顶部为圆角，底部以弧线向外过渡到下方内容，其余标签之间以分隔线隔开。将标签栏紧贴在使用 `tab.active.background` 主题色绘制的内容上方，选中标签即可与内容连为一体。

```rust
use gpui_kit::component::{
    IconName,
    button::{Button, ButtonVariants as _},
};

TabBar::new("folder-tabs")
    .folder()
    .selected_index(0)
    .child(
        Tab::new()
            .label("Account")
            .suffix(Button::new("close").ghost().xsmall().icon(IconName::Close)),
    )
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Documents"))
```

### 不同尺寸

```rust
TabBar::new("tabs").xsmall()
    .child(Tab::new().label("Small"))

TabBar::new("tabs").small()
    .child(Tab::new().label("Small"))

TabBar::new("tabs")
    .child(Tab::new().label("Medium"))

TabBar::new("tabs").large()
    .child(Tab::new().label("Large"))
```

### 带图标的标签

```rust
use gpui_kit::component::{Icon, IconName};

TabBar::new("icon-tabs")
    .child(Tab::default().icon(IconName::User).with_variant(TabVariant::Tab))
    .child(Tab::default().icon(IconName::Settings).with_variant(TabVariant::Tab))
    .child(Tab::default().icon(IconName::Mail).with_variant(TabVariant::Tab))
```

### 前缀和后缀

```rust
use gpui_kit::component::button::Button;
use gpui_kit::component::{h_flex, IconName};

TabBar::new("tabs-with-controls")
    .prefix(
        h_flex()
            .gap_1()
            .child(Button::new("back").ghost().xsmall().icon(IconName::ArrowLeft))
            .child(Button::new("forward").ghost().xsmall().icon(IconName::ArrowRight))
    )
    .suffix(
        h_flex()
            .gap_1()
            .child(Button::new("inbox").ghost().xsmall().icon(IconName::Inbox))
            .child(Button::new("more").ghost().xsmall().icon(IconName::Ellipsis))
    )
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Settings"))
```

### 禁用标签

```rust
TabBar::new("tabs-with-disabled")
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile").disabled(true))
    .child(Tab::new().label("Settings"))
```

### 动态标签

```rust
struct TabsView {
    active_tab: usize,
    tabs: Vec<String>,
}

impl Render for TabsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        TabBar::new("dynamic-tabs")
            .selected_index(self.active_tab)
            .on_click(cx.listener(|view, index, _, cx| {
                view.active_tab = *index;
                cx.notify();
            }))
            .children(
                self.tabs
                    .iter()
                    .map(|tab_name| Tab::new().label(tab_name.clone()))
            )
    }
}
```

### 菜单模式

当标签很多时，可以开启 `menu(true)`，在标签栏末尾显示下拉菜单按钮：

```rust
TabBar::new("tabs-with-menu")
    .menu(true)
    .selected_index(0)
    .child(Tab::new().label("Account"))
    .child(Tab::new().label("Profile"))
    .child(Tab::new().label("Documents"))
    .child(Tab::new().label("Mail"))
    .child(Tab::new().label("Settings"))
```

### 最大标签宽度

使用 `max_width` 限制每个标签的最大宽度。通过 `.label()` 创建的标签会自动截断超长文本并显示省略号。仅图标的标签（`.icon()`）不受此限制。前缀和后缀元素（例如关闭按钮）不会被截断——标签文本会优先让出空间。如果启用了溢出菜单，下拉项仍会显示完整标签文本。

通过 `.child()` 传入自定义内容的标签只会应用宽度限制，需要自行在应当收缩的部分调用 `truncate()`。

```rust
use gpui_kit::{div, px};

TabBar::new("tabs-with-max-width")
    .max_width(px(100.))
    .menu(true)
    .selected_index(0)
    .child(Tab::new().label("Account Settings & Preferences"))
    .child(Tab::new().label("Documents & Files"))
    .child(Tab::new().label("Appearance & Themes"))
    .child(
        Tab::new().child(
            h_flex()
                .gap_1()
                .child(Icon::new(IconName::Bot))
                .child(div().truncate().child("Custom Child Tab")),
        ),
    )
```

## API 参考

### TabBar

| 方法 | 说明 |
| --- | --- |
| `new(id)` | 创建新的标签栏 |
| `child(tab)` | 添加单个标签 |
| `children(tabs)` | 批量添加标签 |
| `selected_index(index)` | 设置当前选中索引 |
| `on_click(fn)` | 点击标签时触发，返回标签索引 |
| `prefix(element)` | 在标签前添加元素 |
| `suffix(element)` | 在标签后添加元素 |
| `last_empty_space(element)` | 自定义尾部空白区域 |
| `track_scroll(handle)` | 绑定滚动句柄，用于显式滚动到指定标签；点击标签时会将其滚入视图，并露出相邻标签的一部分 |
| `menu(bool)` | 启用下拉菜单选择 |
| `max_width(width)` | 设置每个标签的最大宽度；超长文本自动截断 |

### TabBar 变体

| 方法 | 说明 |
| --- | --- |
| `with_variant(variant)` | 为所有子标签设置统一样式 |
| `underline()` | 下划线样式 |
| `pill()` | 胶囊样式 |
| `outline()` | 描边样式 |
| `segmented()` | 分段控制样式 |
| `folder()` | 文件夹索引签样式 |

### Tab

| 方法 | 说明 |
| --- | --- |
| `new()` | 创建新的 Tab |
| `label(label)` | 设置标签文本 |
| `icon(icon)` | 设置标签图标 |
| `with_variant(variant)` | 设置当前 Tab 的样式 |
| `prefix(element)` | 在标签内容前添加元素 |
| `suffix(element)` | 在标签内容后添加元素 |
| `disabled(bool)` | 设置禁用状态 |
| `selected(bool)` | 设置选中状态，通常由 `TabBar` 统一管理 |
| `on_click(fn)` | 为单个标签设置点击回调 |

### 样式

`TabBar` 和 `Tab` 都实现了 `Sizable` trait：

- `xsmall()`：超小尺寸
- `small()`：小尺寸
- `medium()`：中尺寸，默认值
- `large()`：大尺寸

每种样式自带圆角。在 `TabBar` 上调用 `.rounded(..)` 会替换标签栏的圆角；在 `Tab` 上调用会替换该标签的圆角，标记选中状态的高亮（`pill()` 和 `segmented()` 的滑动指示器）也随之使用这个圆角：

```rust
TabBar::new("tabs")
    .segmented()
    .rounded(px(12.))
    .selected_index(0)
    .child(Tab::new().label("Video").rounded(px(12.)))
    .child(Tab::new().label("Music").rounded(px(12.)))
```

## 键盘操作

`TabBar` 只占一个 Tab 焦点位置：按 `Tab` 进入时落在当前选中的标签上（没有选中项时落在第一个可用标签上），再按一次 `Tab` 离开。

| 按键 | 作用 |
| --- | --- |
| `Left` / `Right` | 焦点移到上一个 / 下一个可用标签，到两端后循环。从右到左布局中，下一个标签在左侧。 |
| `Home` / `End` | 焦点移到第一个 / 最后一个可用标签。 |
| `Enter` / `Space` | 激活当前焦点所在的标签，效果与点击相同。 |

移动焦点不会改变选中项，只有激活才会选中。禁用的标签会被跳过。

## 说明

- `TabBar` 负责统一管理所有子标签的选中状态
- 当设置了 `TabBar.on_click` 时，单个 `Tab.on_click` 通常不会生效
- 子标签会自动继承父级 `TabBar` 的样式和尺寸
- 标签过多时可通过 `menu` 或滚动支持提升可用性
