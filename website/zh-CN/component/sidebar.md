---
title: Sidebar
description: 一个可组合、可主题化、可自定义的侧边栏组件。
---

# Sidebar

Sidebar 是一个灵活的应用导航组件，支持折叠状态、嵌套菜单项、头部与底部区域以及响应式布局。它非常适合文件浏览器、后台管理面板和多层级导航界面。

## 导入

```rust
use gpui_kit::component::sidebar::{
    Sidebar, SidebarHeader, SidebarFooter, SidebarGroup,
    SidebarMenu, SidebarMenuItem, SidebarToggleButton
};
```

## 用法

### 基础 Sidebar

```rust
use gpui_kit::component::{sidebar::*, Side};

Sidebar::new()
    .header(
        SidebarHeader::new()
            .child("My Application")
    )
    .child(
        SidebarGroup::new("Navigation")
            .child(
                SidebarMenu::new()
                    .child(
                        SidebarMenuItem::new("Dashboard")
                            .icon(IconName::LayoutDashboard)
                            .on_click(|_, _, _| println!("Dashboard clicked"))
                    )
                    .child(
                        SidebarMenuItem::new("Settings")
                            .icon(IconName::Settings)
                            .on_click(|_, _, _| println!("Settings clicked"))
                    )
            )
    )
    .footer(
        SidebarFooter::new()
            .child("User Profile")
    )
```

### 可折叠 Sidebar

```rust
let mut collapsed = false;

Sidebar::new()
    .collapsed(collapsed)
    .collapsible(true)
    .header(
        SidebarHeader::new()
            .child(
                h_flex()
                    .child(Icon::new(IconName::Home))
                    .when(!collapsed, |this| this.child("Home"))
            )
    )
```

配合切换按钮：

```rust
SidebarToggleButton::new()
    .collapsed(collapsed)
    .on_click(|_, _, _| {
        collapsed = !collapsed;
    })
```

### 嵌套菜单

```rust
SidebarMenuItem::new("Projects")
    .icon(IconName::FolderOpen)
    .active(true)
    .children([
        SidebarMenuItem::new("Web App").active(false),
        SidebarMenuItem::new("Mobile App").active(true),
        SidebarMenuItem::new("Desktop App"),
    ])
```

### 键盘导航

`Sidebar` 中所有菜单的菜单项共占一个 Tab 焦点位置，与源列表一致：上、下方向键跨分组在可见且启用的菜单项之间移动，并跳过分组标题；Home 和 End 跳到整个侧边栏的首项和末项。单独使用的 `SidebarMenu` 为其菜单项占一个 Tab 焦点位置。按 Enter 或空格会调用当前菜单项的点击处理函数。分组标题中的内容（例如 `suffix` 按钮）在 Tab 顺序中保留自己的位置。

右方向键展开子菜单，或移到其中第一个启用的子项。左方向键收起已展开的子菜单，或移到父项。界面从右向左布局时，左右键互换。Tab 和 Shift+Tab 按窗口的焦点顺序继续移动。

菜单按位置记住当前焦点所在的菜单项。如果菜单项可能被插入或重新排序，请为每一项设置稳定的 `id`，焦点和已展开的子菜单就会留在原来的菜单项上：

```rust
SidebarMenuItem::new(account.name.clone()).id(account.id)
```

### 多分组

```rust
Sidebar::new()
    .child(
        SidebarGroup::new("Main")
            .child(
                SidebarMenu::new()
                    .child(SidebarMenuItem::new("Dashboard").icon(IconName::Home))
                    .child(SidebarMenuItem::new("Analytics").icon(IconName::BarChart))
            )
    )
```

### 分组标题操作

使用 `suffix` 在分组标题的末端放置内容，例如向分组中添加项目的按钮。标签会缩短为它让出空间；Sidebar 折叠时，它和标签一起隐藏。

```rust
SidebarGroup::new("Projects")
    .suffix(|_, _| {
        Button::new("new-project")
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .tooltip("New Project")
            .on_click(|_, _, _| {
                // Create a project
            })
    })
    .child(
        SidebarMenu::new()
            .child(SidebarMenuItem::new("Design Engineering").icon(IconName::Frame))
    )
```

### Badge 与后缀

```rust
use gpui_kit::component::{Badge, Switch};

SidebarMenuItem::new("Notifications")
    .icon(IconName::Bell)
    .suffix(
        Badge::new()
            .count(5)
            .child("5")
    )
```

### 头像与前缀

使用 `prefix` 在项目的开头、图标之前放置元素，例如用户的头像。Sidebar 折叠时它会保留，并以标签作为提示；同时设置了前缀和图标的项目此时只显示前缀。

```rust
use gpui_kit::component::avatar::Avatar;

SidebarMenuItem::new("Jason Lee")
    .prefix(|_, _| Avatar::new().name("Jason Lee").xsmall())
```

### 右侧放置

```rust
Sidebar::new()
    .side(Side::Right)
    .width(300)
    .header(
        SidebarHeader::new()
            .child("Right Panel")
    )
```

### 右键菜单

```rust
use gpui_kit::component::menu::PopupMenu;

SidebarMenuItem::new("Project Files")
    .icon(IconName::Folder)
    .context_menu(|menu, _, _| {
        menu.link("Open in Editor", "https://editor.example.com")
            .separator()
            .menu_with_description("Rename", "Rename this project", Box::new(RenameAction))
            .menu_with_description("Delete", "Delete this project", Box::new(DeleteAction))
    })
```

### 自定义宽度与样式

```rust
Sidebar::new()
    .width(280)
    .border_width(2)
    .header(
        SidebarHeader::new()
            .p_4()
            .rounded(cx.theme().radius)
            .child("Custom Styled Sidebar")
    )
```

## 主题

Sidebar 使用一组独立的主题颜色：

```rust
cx.theme().sidebar
cx.theme().sidebar_foreground
cx.theme().sidebar_border
cx.theme().sidebar_accent
cx.theme().sidebar_accent_foreground
cx.theme().sidebar_primary
cx.theme().sidebar_primary_foreground
```

## 示例

### 文件浏览器

```rust
Sidebar::new()
    .header(
        SidebarHeader::new()
            .child(
                h_flex()
                    .gap_2()
                    .child(IconName::Folder)
                    .child("Explorer")
            )
    )
```

### 管理后台

```rust
Sidebar::new()
    .header(
        SidebarHeader::new()
            .child(
                h_flex()
                    .gap_2()
                    .child("Admin Panel")
            )
    )
```

### 设置侧栏

```rust
Sidebar::new()
    .width(300)
    .header(
        SidebarHeader::new()
            .child("Settings")
    )
```
