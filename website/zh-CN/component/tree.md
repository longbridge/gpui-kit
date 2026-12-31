---
title: Tree
description: 用于显示和导航树形结构数据的层级树组件。
---

# Tree

Tree 是一个用于展示层级数据的通用组件，支持展开/折叠、键盘导航、自定义项渲染以及编程式选中控制。它非常适合文件浏览器、菜单树和嵌套数据结构。

## 导入

```rust
use gpui_kit::component::tree::{tree, TreeEntry, TreeEvent, TreeItem, TreeState};
```

## 用法

### 基础树

```rust
let tree_state = cx.new(|cx| {
    TreeState::new(cx).items(vec![
        TreeItem::new("src", "src")
            .expanded(true)
            .child(TreeItem::new("src/lib.rs", "lib.rs"))
            .child(TreeItem::new("src/main.rs", "main.rs")),
        TreeItem::new("Cargo.toml", "Cargo.toml"),
        TreeItem::new("README.md", "README.md"),
    ])
});

tree(&tree_state, |ix, entry, selected, window, cx| {
    ListItem::new(ix)
        .child(
            h_flex()
                .gap_2()
                .child(entry.item().label.clone())
        )
})
```

### 文件树与图标

```rust
tree(&tree_state, |ix, entry, selected, window, cx| {
    let item = entry.item();
    let icon = if !entry.is_folder() {
        IconName::File
    } else if entry.is_expanded() {
        IconName::FolderOpen
    } else {
        IconName::Folder
    };

    ListItem::new(ix)
        .selected(selected)
        .pl(px(16.) * entry.depth() + px(12.))
        .child(
            h_flex()
                .gap_2()
                .child(icon)
                .child(item.label.clone())
        )
})
```

### 动态加载

```rust
impl MyView {
    fn load_files(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let tree_state = self.tree_state.clone();
        cx.spawn(async move |cx| {
            let items = build_file_items(&path).await;
            tree_state.update(cx, |state, cx| {
                state.set_items(items, cx);
            })
        }).detach();
    }
}
```

### 选择处理

```rust
struct MyTreeView {
    tree_state: Entity<TreeState>,
    selected_item: Option<TreeItem>,
}

impl MyTreeView {
    fn handle_selection(&mut self, item: TreeItem, cx: &mut Context<Self>) {
        self.selected_item = Some(item.clone());
        println!("Selected: {} ({})", item.label, item.id);
        cx.notify();
    }
}
```

### 多选

`multiple(true)` 允许用户同时选中多个节点：

```rust
let tree_state = cx.new(|cx| TreeState::new(cx).multiple(true).items(items));
```

| 操作 | 结果 |
| --- | --- |
| 点击 | 只选中这个节点；点击文件夹还会展开或折叠 |
| ⌘ 点击（Windows 和 Linux 上为 Ctrl 点击） | 加入或移出这个节点，不展开文件夹 |
| Shift 点击，`Shift` + `↑/↓` | 选中从锚点开始的可见范围 |
| ⌘ Shift 点击 | 把这个范围加入已有选择 |
| ⌘A / Ctrl+A | 选中所有节点，包括折叠文件夹里的和之后加入的节点 |

文件夹展开或折叠时，节点按 item id 保持选中。折叠进文件夹的节点仍然处于选中状态，再次展开时会重新显示为选中；`selected_indices()` 只按显示顺序返回可见节点。禁用的节点永远不会被选中：全选或 Shift 范围经过它时不包含它，Shift+方向键也会跳过它，与 macOS 大纲视图一致。

```rust
use gpui_component::SelectionChange;

let events = tree_state.read(cx).selection_events().clone();
let _subscription = cx.subscribe(&events, |this, _, _: &SelectionChange, cx| {
    let count = this.tree_state.read(cx).selected_indices().len();
    println!("已选 {count} 项");
});

tree_state.update(cx, |state, cx| state.set_selected_indices([0, 2], cx));
```

多选模式下，只有选择变化时，`selection_events()` 返回的实体才会发出 `SelectionChange`。此时 `selected_index()` 和 `selected_entry()` 返回键盘所在的节点（仅当它处于选中状态时）。不启用 `multiple(true)` 时，⌘ 点击和普通点击一样，行为不变。

### 禁用项

```rust
TreeItem::new("protected", "Protected Folder")
    .disabled(true)
    .child(TreeItem::new("secret.txt", "secret.txt"))
```

### 编程式控制

```rust
if let Some(entry) = tree_state.read(cx).selected_entry() {
    println!("Current selection: {}", entry.item().label);
}

tree_state.update(cx, |state, cx| {
    state.set_selected_index(Some(2), cx);
});
```

## API 参考

### TreeState

- `new(cx)`
- `items(items)`
- `set_items(items, cx)`
- `selected_index()`
- `set_selected_index(ix, cx)`
- `set_selected_item(item, cx)`
- `selected_entry()`
- `multiple(bool)` - 允许同时选中多个节点
- `selected_indices()` - 返回所有选中的可见节点
- `set_selected_indices(indices, cx)` - 替换选中的节点
- `selection_events()` - 发出 `SelectionChange` 的实体
- `scroll_to_item(ix, strategy)`
- `focus(window, cx)`
- `focus_handle(cx)`（`Focusable`）

### TreeItem

- `new(id, label)`
- `child(item)`
- `children(items)`
- `expanded(bool)`
- `disabled(bool)`

### TreeEntry

- `item()`
- `depth()`
- `is_folder()`
- `is_expanded()`
- `is_disabled()`

## 键盘导航

| 按键 | 行为 |
| --- | --- |
| `↑` | 选中上一个节点 |
| `↓` | 选中下一个节点 |
| `←` | 折叠当前节点或移动到父级 |
| `→` | 展开当前节点 |
| `Home` / `End` | 选中第一个或最后一个可见节点，跳过禁用的节点 |
| `Shift` + `↑/↓` | 扩展选择（需 `multiple(true)`） |
| `⌘A` / `Ctrl+A` | 选中所有节点，包括折叠文件夹里的节点（需 `multiple(true)`） |
| `Enter` | 切换展开/折叠 |
| 字母 | 选中下一个标签以这些字母开头的可见节点，跳过禁用的节点 |
| `Space` | 自定义动作 |

输入一个字母会选中下一个以该字母开头的节点，再次输入同一个字母则继续移到后一个匹配的节点。间隔不到一秒的连续输入会组合匹配，例如依次输入 `r`、`e` 会找到 `README.md`。匹配的是 `TreeItem::label`，不区分大小写。

### 显示键盘焦点

无论 Tree 是否拥有键盘焦点，方向键都从选中项开始移动。`TreeState` 实现了 `Focusable`，视图可以据此区分两者，例如只在 Tree 获得焦点时绘制焦点环：

```rust
let focused = tree_state.read(cx).focus_handle(cx).contains_focused(window, cx);
```

## 滚动回弹

```rust
Tree::new(&state, render_item).scroll_bounce(true)
```

开启 `scroll_bounce(true)` 后，超出视口高度的内容在精细像素滚动到达顶部或底部时越过边缘并弹回，例如 macOS 上的触控板或 Magic Mouse。普通鼠标滚轮产生按行滚动，不触发回弹。新的精细滚动手势或反向精细滚动会接管回弹；普通滚轮输入会取消回弹并正常滚动。逻辑滚动位置始终限制在正常范围内，滚动条保持固定。内容未超出视口时不回弹。iOS、Android 和 macOS 默认开启（与系统自带的滚动视图一致），其他平台默认关闭；系统要求减弱动态效果时不产生位移。
