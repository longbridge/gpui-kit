---
title: DataTable
description: 支持虚拟滚动、排序、筛选和列管理的高性能数据表格。
---

# DataTable

DataTable 是一个面向大数据集场景的高性能表格组件。它支持虚拟滚动、列配置、排序、筛选、行/列/单元格选择、自定义单元格渲染以及右键菜单，适合展示成千上万条数据同时保持流畅体验。

## 核心特性

- 多种选择模式：支持行、列和单元格选择
- 虚拟滚动：适合大体量数据集
- 列管理：支持固定列、调整列宽、列移动
- 排序：内建排序能力
- 键盘导航：完整键盘交互支持
- 自定义单元格：每个单元格都可以渲染任意 GPUI 内容
- 右键菜单：支持行和单元格上下文菜单
- 无限加载：滚动到底部时按需加载更多数据

## 导入

```rust
use gpui_kit::component::table::{
    DataTable, TableState, TableDelegate,
    Column, ColumnSort, ColumnFixed,
    TableEvent
};
```

## 用法

### 基础表格

要创建一个 DataTable，需要实现 `TableDelegate`，提供列定义和数据渲染逻辑，再通过 `TableState` 管理状态。

```rust
use std::ops::Range;
use gpui_kit::{App, Context, Window, IntoElement};
use gpui_kit::component::table::{DataTable, TableDelegate, Column, ColumnSort};

struct MyData {
    id: usize,
    name: String,
    age: u32,
    email: String,
}

struct MyTableDelegate {
    data: Vec<MyData>,
    columns: Vec<Column>,
}

impl MyTableDelegate {
    fn new() -> Self {
        Self {
            data: vec![
                MyData { id: 1, name: "John".to_string(), age: 30, email: "john@example.com".to_string() },
                MyData { id: 2, name: "Jane".to_string(), age: 25, email: "jane@example.com".to_string() },
            ],
            columns: vec![
                Column::new("id", "ID").width(60.),
                Column::new("name", "Name").width(150.).sortable(),
                Column::new("age", "Age").width(80.).sortable(),
                Column::new("email", "Email").width(200.),
            ],
        }
    }
}

impl TableDelegate for MyTableDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.data.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, _: &mut Context<TableState<Self>>) -> impl IntoElement {
        let row = &self.data[row_ix];
        let col = &self.columns[col_ix];

        match col.key.as_ref() {
            "id" => row.id.to_string(),
            "name" => row.name.clone(),
            "age" => row.age.to_string(),
            "email" => row.email.clone(),
            _ => "".to_string(),
        }
    }
}

let delegate = MyTableDelegate::new();
let state = cx.new(|cx| TableState::new(delegate, window, cx));
```

## 列配置

列支持丰富的配置能力：

```rust
Column::new("id", "ID")

Column::new("name", "Name")
    .sortable()
    .width(150.)

Column::new("price", "Price")
    .text_right()
    .sortable()

Column::new("name", "Name")
    .fixed(ColumnFixed::Left)

Column::new("actions", "Actions")
    .fixed(ColumnFixed::Right)
    .resizable(false)
    .movable(false)
```

常用能力包括：

- `sortable()` 开启排序
- `width()` 设置宽度
- `fixed(ColumnFixed::Left)` 固定到左侧，`fixed(ColumnFixed::Right)` 固定到右侧；左侧固定列须排在最前，右侧固定列须排在最后
- `resizable(false)` 禁止调整列宽
- `movable(false)` 禁止拖动列顺序
- `text_right()` / `text_center()` 设置对齐

## 虚拟滚动

DataTable 默认面向大数据场景设计。即使数据量达到数千或上万行，也只会渲染当前可见区域附近的内容。

```rust
impl TableDelegate for LargeDataDelegate {
    fn rows_count(&self, _: &App) -> usize {
        self.data.len()
    }

    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, _: &mut Context<TableState<Self>>) -> impl IntoElement {
        let row = &self.data[row_ix];
        format_cell_data(row, col_ix)
    }

    fn visible_rows_changed(&mut self, visible_range: Range<usize>, _: &mut Window, _: &mut Context<TableState<Self>>) {
        // 可在这里根据可见区做数据预取或缓存更新
    }
}
```

## 冻结顶部数据行

创建 `TableState` 时调用 `.frozen_rows(2)`，将前两条数据行固定在表头下方。
较矮的视口可能只冻结部分行，为滚动区留出空间。用 `frozen_row_count(cx)`
读取实际冻结行数。视口或行高变化后请重新读取。用 `set_frozen_rows(count, cx)` 修改请求冻结的行数。
排序和筛选可以改变排在顶部的数据。冻结区与滚动区共用列宽、固定列和横向滚动位置。

`scroll_to_row` 和选中事件都使用表格行索引。`visible_range().rows()`
和 `visible_rows_changed` 返回滚动区的可见范围。冻结行的范围为
`0..state.frozen_row_count(cx)`。

## 排序

排序逻辑需要由你的 `TableDelegate` 实现：

```rust
impl TableDelegate for MyTableDelegate {
    fn perform_sort(&mut self, col_ix: usize, sort: ColumnSort, _: &mut Window, _: &mut Context<TableState<Self>>) {
        let col = &self.columns[col_ix];

        match col.key.as_ref() {
            "name" => match sort {
                ColumnSort::Ascending => self.data.sort_by(|a, b| a.name.cmp(&b.name)),
                ColumnSort::Descending => self.data.sort_by(|a, b| b.name.cmp(&a.name)),
                ColumnSort::Default => self.data.sort_by(|a, b| a.id.cmp(&b.id)),
            },
            "age" => match sort {
                ColumnSort::Ascending => self.data.sort_by(|a, b| a.age.cmp(&b.age)),
                ColumnSort::Descending => self.data.sort_by(|a, b| b.age.cmp(&a.age)),
                ColumnSort::Default => self.data.sort_by(|a, b| a.id.cmp(&b.id)),
            },
            _ => {}
        }
    }
}
```

### 多列排序

创建 `TableState` 时调用 `.multi_sort(true)`，并实现
`TableDelegate::perform_multi_sort` 来排列数据行。回调按优先级从高到低
传入列键和排序方向。切片为空时恢复默认顺序。排序箭头旁的数字表示优先级。
点击排序按钮只按当前列排序，按住 Shift 点击则保留其他排序列。排序按钮
获得焦点后，Enter 和 Shift+Enter 分别对应这两种操作。排序方向依次切换为
降序、升序和取消排序。为每列指定唯一的 `Column::key`，拖动列
后仍能保留排序优先级。自动调整列宽时，请为优先级数字预留空间。

## 右键菜单

你可以为行或单元格提供右键菜单：

```rust
impl TableDelegate for MyTableDelegate {
    fn context_menu(&mut self, row_ix: usize, menu: PopupMenu, _: &mut Window, _: &mut Context<TableState<Self>>) -> PopupMenu {
        let row = &self.data[row_ix];
        menu.menu(format!("Edit {}", row.name), Box::new(EditRowAction(row_ix)))
            .menu("Delete", Box::new(DeleteRowAction(row_ix)))
            .separator()
            .menu("Duplicate", Box::new(DuplicateRowAction(row_ix)))
    }
}
```

## 自定义单元格

DataTable 的一个重要能力是每个单元格都可以渲染复杂内容：

```rust
impl TableDelegate for MyTableDelegate {
    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        let row = &self.data[row_ix];
        let col = &self.columns[col_ix];

        match col.key.as_ref() {
            "status" => {
                let (color, text) = match row.status {
                    Status::Active => (cx.theme().green, "Active"),
                    Status::Inactive => (cx.theme().red, "Inactive"),
                    Status::Pending => (cx.theme().yellow, "Pending"),
                };

                div()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .bg(color.opacity(0.1))
                    .text_color(color)
                    .child(text)
            }
            _ => row.get_field_value(col.key.as_ref()).into_any_element(),
        }
    }
}
```

## 无障碍

屏幕阅读器读不到 `render_td` 绘制的文本。通过 `cell_label` 返回每个单元格的文本，屏幕阅读器才能读出单元格内容：

```rust
impl TableDelegate for MyTableDelegate {
    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        let row = self.data.get(row_ix)?;
        Some(row.get_field_value(self.columns.get(col_ix)?.key.as_ref()).into())
    }
}
```

每一行的名称默认由其单元格的标签以逗号连接而成（例如 "Alice, Active, 80%"）。如需其他名称，可重写 `row_label`；返回 `None` 则不为该行命名。

## 选择模式

DataTable 支持三种主要选择模式：

```rust
let state = cx.new(|cx| {
    TableState::new(delegate, window, cx)
        .row_selectable(true)
        .col_selectable(false)
        .cell_selectable(false)
});

let state = cx.new(|cx| {
    TableState::new(delegate, window, cx)
        .row_selectable(false)
        .col_selectable(true)
        .cell_selectable(false)
});

let state = cx.new(|cx| {
    TableState::new(delegate, window, cx)
        .row_selectable(true)
        .col_selectable(false)
        .cell_selectable(true)
});
```

### 修饰键点击

按住 ⌘（Windows 和 Linux 上为 Ctrl）或 Shift 点击行时，表格会像普通点击一样选中该行。如果 delegate 自己维护多行选择并处理这些点击（通常在鼠标按下时），请关闭表格对这类点击的选择，避免覆盖 delegate 的选择：

```rust
let state = cx.new(|cx| {
    TableState::new(delegate, window, cx)
        .select_on_modifier_click(false)
});
```

启用[多选](#多选)后，表格自己处理修饰键点击，`select_on_modifier_click` 不再生效。

### 多选

`multiple(true)` 允许用户同时选中多行；再加上 `cell_selectable(true)`，还可以选中[一片单元格](#选中一片单元格)。列仍然只能单选。

```rust
let state = cx.new(|cx| TableState::new(delegate, window, cx).multiple(true));
```

| 操作 | 结果 |
| --- | --- |
| 点击 | 只选中这一行 |
| ⌘ 点击（Windows 和 Linux 上为 Ctrl 点击） | 加入或移出这一行 |
| Shift 点击，`Shift` + `↑/↓/Home/End/PageUp/PageDown` | 选中从锚点到当前行的范围；锚点是最近一次不带 Shift 点击的行 |
| ⌘ Shift 点击 | 把这个范围加入已有选择 |
| ⌘A / Ctrl+A | 全选，之后新增的行也算选中 |
| `Escape` | 清除选择 |

没有行标识时，行被排序或筛选后，选择停留在原来的行位置上。在 `TableDelegate::row_key` 里返回稳定的标识，选择就会跟着行走。被筛选隐藏的行仍保持选中，清除筛选后会重新显示为选中。要么每一行都返回标识，要么都不返回。绘制时每个可见行都会调用一次，所以它必须是 O(1) 且不分配内存，最好用 `u64` id：

```rust
use gpui_component::SelectionKey;

impl TableDelegate for FilesDelegate {
    fn row_key(&self, row_ix: usize, _: &App) -> Option<SelectionKey> {
        self.files.get(row_ix).map(|file| SelectionKey::from(file.id))
    }
    // ...
}
```

在 `perform_sort` 之外修改了行数据时，调用 `refresh(cx)`，让表格重新找到锚点和键盘所在的行。

按问题选开销最小的读取方式：

| 方法 | 开销 | 用途 |
| --- | --- | --- |
| `selected_row_count(cx)` | O(1)；有行标识时，`refresh` 后的第一次调用会把每行的标识读一遍 | 标签和确认提示，比如“删除 12 行？”。和 `selected_rows(cx)` 一样只计算当前的行 |
| `is_row_selected(row_ix, cx)` | O(1) | 决定右键菜单的作用对象：右键的行在选择里就作用于整个选择，否则只作用于这一行 |
| `selected_rows(cx)` | 有行标识或全选后为 O(行数) | 对每个选中行执行命令 |
| `set_selected_rows(rows, cx)` | O(传入行数) | 恢复选择 |

多选模式下，只有选择、锚点或键盘所在的行变化时，`selection_events()` 返回的实体才会发出 `SelectionChange`。`TableEvent::SelectRow` 仍然报告键盘所在的行；这一行处于选中状态时，`selected_row()` 返回它。

```rust
use gpui_component::SelectionChange;

let events = table.read(cx).selection_events().clone();
let _subscription = cx.subscribe(&events, |this, _, _: &SelectionChange, cx| {
    let count = this.table.read(cx).selected_row_count(cx);
    println!("已选 {count} 行");
});
```

### 单元格选择

启用 `cell_selectable(true)` 后：

- 点击单元格可以直接选中
- 可以用方向键在单元格之间移动
- 可以监听双击和右键事件
- 可以程序化设置当前选中单元格

```rust
// 只有在选中单元格时才有值；选中行或列时返回 `None`
if let Some((row_ix, col_ix)) = state.read(cx).selected_cell() {
    println!("Current cell: ({}, {})", row_ix, col_ix);
}

state.update(cx, |state, cx| {
    state.set_selected_cell(5, 3, cx);
});
```

#### 选中一片单元格

同时设置 `multiple(true)` 时，用户可以选中一个矩形范围内的单元格：

```rust
let state = cx.new(|cx| {
    TableState::new(delegate, window, cx)
        .multiple(true)
        .cell_selectable(true)
});
```

| 操作 | 结果 |
| --- | --- |
| Shift 点击，`Shift` + `↑/↓/←/→/Home/End/PageUp/PageDown` | 选中从锚点到当前单元格的范围；锚点是最近一次不带 Shift 选中的单元格 |
| 拖动 | 选中拖过的单元格，拖到边缘时自动滚动 |
| ⌘A / Ctrl+A | 已选中单元格时，选中所有单元格 |
| ⌘C / Ctrl+C | 复制选中的单元格 |
| 点击，或按方向键 | 回到只选中一个单元格 |
| `Escape` | 清除选择 |

`selected_cells()` 返回这个范围的行和列，`selected_cell()` 返回键盘所在的单元格，它是范围的一个角。两者有变化时，`selection_events()` 发出 `SelectionChange`。范围内如果有 `selectable(false)` 的列，这一列的单元格不会被选中。

行重新排序时，范围留在原来的位置，实现了 `TableDelegate::row_key` 也一样。`refresh` 之后如果少了行或列，范围只保留还在的部分。

```rust
if let Some((rows, cols)) = state.read(cx).selected_cells() {
    println!("行 {rows:?}，列 {cols:?}");
}
```

同时启用 `multiple(true)` 和 `cell_selectable(true)` 后，复制选区与导出数据都使用 `cell_text`。请确认委托返回的文本适合写入剪贴板。复制时会跳过不可选的列，并为带有制表符或换行的单元格加上引号，方便粘贴到电子表格。

菜单项可以向聚焦的表格派发 `gpui_kit::component::input::Copy`。已选中的文本优先。选中整行或选区内没有文本时，复制由应用处理。

### 读取和写入选中状态

表格同一时刻只有一个选中状态：未选中、选中一行、选中一列或选中一个单元格。`selection()` 把它作为一个 `TableSelection` 值返回，`set_selection()` 则整体写回，保存和恢复选中状态只需一读一写：

```rust
use gpui_component::table::TableSelection;

match state.read(cx).selection() {
    TableSelection::None => {}
    TableSelection::Row(row_ix) => println!("Row {row_ix}"),
    TableSelection::Column(col_ix) => println!("Column {col_ix}"),
    TableSelection::Cell(row_ix, col_ix) => println!("Cell ({row_ix}, {col_ix})"),
}

state.update(cx, |state, cx| {
    // 滚动和事件与 `set_selected_cell(5, 3, cx)` 完全一致
    state.set_selection(TableSelection::Cell(5, 3), cx);
});
```

`selected_row()`、`selected_col()`、`selected_cell()` 三个方法各自只回答自己那一类选中。`selected_row()` 只有在行本身被选中时才返回 `Some`，选中单元格不会通过它体现；选中一行之后，`selected_cell()` 也会变回 `None`。需要知道选中单元格所在的行时，从单元格映射：

```rust
let row_ix = state.read(cx).selected_cell().map(|(row_ix, _)| row_ix);
```

键盘导航会在模式切换后记住上一次的行列位置。选中一列后按 `Down`，会从之前选中的那一行继续移动，即使列模式下 `selected_row()` 返回的是 `None`。

## 列宽调整与列移动

```rust
let state = cx.new(|cx| {
    TableState::new(delegate, window, cx)
        .col_resizable(true)
        .col_movable(true)
        .sortable(true)
        .col_selectable(true)
        .row_selectable(true)
});
```

可以通过事件监听这些变化：

```rust
cx.subscribe_in(&state, window, |view, table, event, _, cx| {
    match event {
        TableEvent::ColumnWidthsChanged(widths) => {
            save_column_widths(widths);
        }
        TableEvent::MoveColumn(from_ix, to_ix) => {
            save_column_order(from_ix, to_ix);
        }
        _ => {}
    }
}).detach();
```

### 按内容自动调整列宽

当 delegate 实现了 `TableDelegate::fit_column` 时，双击列宽调整手柄会把该列调整为其最宽内容的宽度。`fit_column` 返回内容本身的宽度，表格会加上单元格内边距，按列的 `min_width` 和 `max_width` 限制，并发出 `TableEvent::ColumnWidthsChanged`。默认返回 `None`，此时列宽保持不变。可排序列的表头还包含表格绘制的排序图标（0.75rem 图标，两侧各 2 px 内边距），测量表头时需要计入。

```rust
impl TableDelegate for MyTableDelegate {
    fn fit_column(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        // 用 `window.text_system().shape_line(..)` 测量 `col_ix` 的表头和每一行的文本，
        // 返回其中最宽的宽度。
        Some(self.widest_text(col_ix, window, cx))
    }
}
```

也可以在代码中调用 `TableState::fit_col(col_ix, window, cx)`，并用 `TableState::col_width(col_ix)` 读取列当前的绘制宽度。

### 让列占满剩余宽度

末尾的路径、描述等列需要占满其他列留下的宽度时，让 `TableDelegate::fill_column` 对该列返回 `true`。表格宽度变化时，列宽会随之调整：

```rust
impl TableDelegate for MyTableDelegate {
    fn column(&self, col_ix: usize, _: &App) -> Column {
        match col_ix {
            0 => Column::new("name", "Name").width(px(180.)),
            1 => Column::new("size", "Size").width(px(80.)),
            _ => Column::new("path", "Path").min_width(px(120.)),
        }
    }

    fn fill_column(&self, col_ix: usize, _: &App) -> bool {
        col_ix == 2
    }
}
```

- 列宽不会小于 `min_width`，空间不足时表格改为横向滚动。`width` 和 `max_width` 不限制占满后的宽度，但 `max_width` 仍然限制手动调整。
- 多个这样的列平分剩余宽度。
- 用户手动调整过的列会保持调整后的宽度，直到调用 `TableState::refresh`。恢复已保存的列宽时，把它设为该列的 `width`，并让 `fill_column` 对该列返回 `false`。
- 固定列始终使用自己的宽度。
- 有列占满剩余宽度时，表格不再渲染 `render_last_empty_col`，最后一列与表格边缘对齐。

## 无限加载

如果你的数据来自分页接口或流式加载，可以在 delegate 中实现按需加载：

```rust
impl TableDelegate for MyTableDelegate {
    fn has_more(&self, _: &App) -> bool {
        self.has_more_data
    }

    fn load_more_threshold(&self) -> usize {
        50
    }

    fn loading(&self, _: &App) -> bool {
        self.loading
    }
}
```

## 表格样式

`DataTable` 实现了 `Sizable`：可以用 `.small()`、`.large()` 等预设尺寸调整表格密度，也可以传入自定义像素值来设置行高。表头默认沿用这个行高；用 `header_row_height` 可以单独设置每一行表头的高度，分组表头的每一行也使用这个高度。

```rust
use gpui_kit::px;
use gpui_kit::component::Sizable as _;

DataTable::new(&state)
    .with_size(px(32.))
    .header_row_height(px(48.))
    .stripe(true)
    .bordered(true)
    .fixed_cols_border(true)
    .scrollbar_visible(true, true)
    .scrollbar_mode(ScrollbarMode::Always)
```

### 按列设置表头背景

实现 `TableDelegate::th_bg` 可以填充整列表头，包括内边距以及排序控件和列宽调整手柄下方的区域。返回 `None` 时沿用表格的表头背景。

```rust
// 在 TableDelegate 实现中
fn th_bg(&self, col_ix: usize, cx: &App) -> Option<Background> {
    (col_ix == 0).then(|| cx.theme().tokens.secondary.into())
}
```

`render_th` 用于提供表头单元格的内容。

## 键盘快捷键

### 行选择模式

- `↑/↓` 在行之间移动
- `←/→` 在列之间移动
- `Home` / `End` 跳到第一行或最后一行
- `PageUp/PageDown` 按页移动
- `Escape` 清除选中

启用 `multiple(true)` 后，`Shift` 加上面任一纵向按键会从锚点扩展选择，`⌘A`（Windows 和 Linux 上为 `Ctrl+A`）选中所有行。

两种模式下，Tab 和 Shift+Tab 都会把焦点移出表格：整个表格只占一个 Tab 停靠点。

### 单元格选择模式

- `↑/↓` 在当前列中上下移动
- `←/→` 在当前行中左右移动
- `Escape` 清除选中

## API 参考

### 核心类型

- [DataTable] - 表格组件本体
- [TableState] - 表格状态管理
- [TableDelegate] - 数据源和渲染协议
- [Column] - 列定义
- [TableEvent] - 表格事件
- [TableSelection] - 当前选中状态的单一值：`None`、`Row`、`Column` 或 `Cell`

### 常见方法

#### TableState

- `new(delegate, window, cx)`
- `cell_selectable(bool)`
- `row_selectable(bool)`
- `col_selectable(bool)`
- `multiple(bool)` - 允许同时选中多行；再加上 `cell_selectable(true)`，还可以选中一片单元格
- `selected_rows(cx)` - 按显示顺序返回所有选中行
- `set_selected_rows(rows, cx)` - 替换选中的行
- `is_row_selected(row_ix, cx)` - 某一行是否选中，O(1)
- `selected_row_count(cx)` - 选中行数，O(1)
- `selection_events()` - 多选变化时发出 `SelectionChange` 的实体
- `selection()` - 以 `TableSelection` 返回当前选中状态
- `set_selection(selection, cx)` - 以 `TableSelection` 设置选中状态，`TableSelection::None` 表示清除
- `selected_cell()` - 仅在选中单元格时有值
- `selected_cells()` - 返回选中单元格的行和列，仅在选中单元格时有值
- `set_selected_cell(row_ix, col_ix, cx)`
- `selected_row()` - 仅在行本身被选中时有值
- `selected_col()` - 仅在列本身被选中时有值
- `clear_selection(cx)`
- `scroll_to_row(row_ix, cx)`
- `scroll_to_col(col_ix, cx)`
- `col_width(col_ix)` - 返回列当前的绘制宽度
- `fit_col(col_ix, window, cx)` - 把列调整为其内容的宽度，等同于双击列宽调整手柄

#### Column

- `new(key, name)`
- `width(pixels)`
- `sortable()`
- `ascending()`
- `descending()`
- `text_right()`
- `text_center()`
- `fixed(ColumnFixed)`
- `fixed_left()` / `fixed_right()`
- `resizable(bool)`
- `movable(bool)`
- `selectable(bool)`
- `max_width(pixels)` - 设置拖拽调整列宽时的最大宽度，默认为 1200px；需要更宽的列时可以显式设置更大的值

[DataTable]: https://docs.rs/gpui-component/latest/gpui_component/table/struct.DataTable.html
[TableState]: https://docs.rs/gpui-component/latest/gpui_component/table/struct.TableState.html
[TableDelegate]: https://docs.rs/gpui-component/latest/gpui_component/table/trait.TableDelegate.html
[Column]: https://docs.rs/gpui-component/latest/gpui_component/table/struct.Column.html
[TableEvent]: https://docs.rs/gpui-component/latest/gpui_component/table/enum.TableEvent.html
[TableSelection]: https://docs.rs/gpui-component/latest/gpui_component/table/enum.TableSelection.html
[ColumnSort]: https://docs.rs/gpui-component/latest/gpui_component/table/enum.ColumnSort.html
[ColumnFixed]: https://docs.rs/gpui-component/latest/gpui_component/table/enum.ColumnFixed.html

## 筛选、行分组与单元格编辑

运行 `cargo run -p gpui-kit --example data_table_workflows`，查看带有两列筛选、
可折叠仓库分组和可编辑数量的订单表。示例将应用数据和 `TableDelegate` 返回的
可见行分开保存。修改筛选条件或折叠分组后，按行标识恢复选中项。单元格编辑
按订单 ID 保存，显示索引只用于定位当前界面。

## 滚动回弹

```rust
DataTable::new(&state).scroll_bounce(true)
```

开启 `scroll_bounce(true)` 后，超出视口高度的内容在精细像素滚动到达顶部或底部时越过边缘并弹回，例如 macOS 上的触控板或 Magic Mouse。普通鼠标滚轮产生按行滚动，不触发回弹。新的精细滚动手势或反向精细滚动会接管回弹；普通滚轮输入会取消回弹并正常滚动。逻辑滚动位置始终限制在正常范围内，滚动条保持固定，表头也保持固定。内容未超出视口时不回弹。iOS、Android 和 macOS 默认开启（与系统自带的滚动视图一致），其他平台默认关闭；系统要求减弱动态效果时不产生位移。
