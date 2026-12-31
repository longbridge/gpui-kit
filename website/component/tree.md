---
title: Tree
description: A hierarchical tree view component for displaying and navigating tree-structured data.
---

# Tree

A versatile tree component for displaying hierarchical data with expand/collapse functionality, keyboard navigation, and custom item rendering. Perfect for file explorers, navigation menus, or any nested data structure.

## Import

```rust
use gpui_kit::component::tree::{tree, TreeEntry, TreeEvent, TreeItem, TreeState};
```

## Usage

### Basic Tree

```rust
// Create tree state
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

// Render tree
tree(&tree_state, |ix, entry, selected, window, cx| {
    ListItem::new(ix)
        .child(
            h_flex()
                .gap_2()
                .child(entry.item().label.clone())
        )
})
```

### File Tree with Icons

```rust
use gpui_kit::component::{ListItem, IconName, h_flex};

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
        .pl(px(16.) * entry.depth() + px(12.)) // Indent based on depth
        .child(
            h_flex()
                .gap_2()
                .child(icon)
                .child(item.label.clone())
        )
        .on_click(cx.listener(move |_, _, _, _| {
            // Handle item click
        }))
})
```

### Dynamic Tree Loading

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

fn build_file_items(path: &Path) -> Vec<TreeItem> {
    let mut items = Vec::new();
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Unknown")
                .to_string();

            if path.is_dir() {
                let children = build_file_items(&path);
                items.push(TreeItem::new(path.to_string_lossy(), name)
                    .children(children));
            } else {
                items.push(TreeItem::new(path.to_string_lossy(), name));
            }
        }
    }
    items
}
```

### Tree with Selection Handling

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

// In render method
tree(&self.tree_state, {
    let view = cx.entity();
    move |ix, entry, selected, window, cx| {
        view.update(cx, |this, cx| {
            ListItem::new(ix)
                .selected(selected)
                .child(entry.item().label.clone())
                .on_click(cx.listener({
                    let item = entry.item().clone();
                    move |this, _, _, cx| {
                        this.handle_selection(item.clone(), cx);
                    }
                }))
        })
    }
})
```

### Multiple Selection

`multiple(true)` lets users select more than one entry:

```rust
let tree_state = cx.new(|cx| TreeState::new(cx).multiple(true).items(items));
```

| Gesture | Result |
| --- | --- |
| Click | Selects only that entry, and opens or closes a folder |
| ⌘-click (Ctrl-click on Windows and Linux) | Adds or removes the entry without opening a folder |
| Shift-click, `Shift` + `↑/↓` | Selects the visible range from the anchor |
| ⌘-Shift-click | Adds the range to the selection |
| ⌘A / Ctrl+A | Selects every entry, including those in collapsed folders and those added later |

Entries keep their selection by item id while folders open and close. An entry
hidden in a collapsed folder stays selected and shows it again when the folder
opens; `selected_indices()` reports visible entries only, in display order.
A disabled entry is never selected: Select All or a Shift range that spans it
leaves it out, and Shift+arrows pass over it, as in a macOS outline view.

```rust
use gpui_component::SelectionChange;

let events = tree_state.read(cx).selection_events().clone();
let _subscription = cx.subscribe(&events, |this, _, _: &SelectionChange, cx| {
    let count = this.tree_state.read(cx).selected_indices().len();
    println!("{count} selected");
});

tree_state.update(cx, |state, cx| state.set_selected_indices([0, 2], cx));
```

In multiple mode, the entity returned by `selection_events()` emits
`SelectionChange` only when the selection changes. `selected_index()` and
`selected_entry()` return the entry the
keyboard is on while it is selected. Without `multiple(true)`, ⌘-click behaves
like a plain click, as before.

### Disabled Items

```rust
TreeItem::new("protected", "Protected Folder")
    .disabled(true)
    .child(TreeItem::new("secret.txt", "secret.txt"))
```

### Programmatic Tree Control

```rust
// Get current selection
if let Some(entry) = tree_state.read(cx).selected_entry() {
    println!("Current selection: {}", entry.item().label);
}

// Set selection programmatically (by selected_index)
tree_state.update(cx, |state, cx| {
    state.set_selected_index(Some(2), cx); // Select third item
});

// Set selection programmatically (by tree item)
tree_state.update(cx, |state, cx| {
    state.set_selected_item(Some(item), cx); // Select third item
});

// Scroll to specific item
tree_state.update(cx, |state, _| {
    state.scroll_to_item(5, gpui_kit::ScrollStrategy::Center);
});

// Clear selection (by selected_index)
tree_state.update(cx, |state, cx| {
    state.set_selected_index(None, cx);
});

// Clear selection (by tree item)
tree_state.update(cx, |state, cx| {
    state.set_selected_item(None, cx);
});
```

## API Reference

### TreeState

| Method                         | Description                      |
|--------------------------------|----------------------------------|
| `new(cx)`                      | Create a new tree state          |
| `items(items)`                 | Set initial tree items           |
| `set_items(items, cx)`         | Update tree items and notify     |
| `selected_index()`             | Get currently selected index     |
| `set_selected_index(ix, cx)`   | Set selected index               |
| `set_selected_item(item, cx)`  | Set selected by tree item        |
| `selected_item(item, cx)`      | Get currently selected tree item |
| `selected_entry()`             | Get currently selected entry     |
| `multiple(bool)`               | Allow more than one selected entry |
| `selected_indices()`           | Get every selected visible entry |
| `set_selected_indices(indices, cx)` | Replace the selected entries |
| `selection_events()`           | The entity that emits `SelectionChange` |
| `scroll_to_item(ix, strategy)` | Scroll to specific item          |
| `focus(window, cx)`            | Move keyboard focus to the tree  |
| `focus_handle(cx)`             | The tree's focus handle (`Focusable`) |

### TreeItem

| Method            | Description                            |
| ----------------- | -------------------------------------- |
| `new(id, label)`  | Create new tree item with ID and label |
| `child(item)`     | Add single child item                  |
| `children(items)` | Add multiple child items               |
| `expanded(bool)`  | Set expanded state                     |
| `disabled(bool)`  | Set disabled state                     |
| `is_folder()`     | Check if item has children             |
| `is_expanded()`   | Check if item is expanded              |
| `is_disabled()`   | Check if item is disabled              |

### TreeEntry

| Method          | Description                 |
| --------------- | --------------------------- |
| `item()`        | Get the source TreeItem     |
| `depth()`       | Get item depth in tree      |
| `is_folder()`   | Check if entry has children |
| `is_expanded()` | Check if entry is expanded  |
| `is_disabled()` | Check if entry is disabled  |

### tree() Function

| Parameter     | Description                           |
| ------------- | ------------------------------------- |
| `state`       | `Entity<TreeState>` for managing tree |
| `render_item` | Closure for rendering each item       |

#### Render Item Closure

```rust
Fn(usize, &TreeEntry, bool, &mut Window, &mut App) -> ListItem
```

- `usize`: Item index in flattened tree
- `&TreeEntry`: Tree entry with item and metadata
- `bool`: Whether item is currently selected
- `&mut Window`: Current window context
- `&mut App`: Application context
- Returns: `ListItem` for rendering

## Examples

### Lazy Loading Tree

```rust
struct LazyTreeView {
    tree_state: Entity<TreeState>,
    loaded_paths: HashSet<String>,
}

impl LazyTreeView {
    fn load_children(&mut self, item_id: &str, cx: &mut Context<Self>) {
        if self.loaded_paths.contains(item_id) {
            return;
        }

        let path = PathBuf::from(item_id);
        if path.is_dir() {
            let tree_state = self.tree_state.clone();
            let item_id = item_id.to_string();

            cx.spawn(async move |cx| {
                let children = load_directory_children(&path).await;
                tree_state.update(cx, |state, cx| {
                    // Update specific item with loaded children
                    state.update_item_children(&item_id, children, cx);
                })
            }).detach();

            self.loaded_paths.insert(item_id.to_string());
        }
    }
}
```

### Search and Filter

```rust
struct SearchableTree {
    tree_state: Entity<TreeState>,
    original_items: Vec<TreeItem>,
    search_query: String,
}

impl SearchableTree {
    fn filter_tree(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search_query = query.to_string();

        let filtered_items = if query.is_empty() {
            self.original_items.clone()
        } else {
            filter_tree_items(&self.original_items, query)
        };

        self.tree_state.update(cx, |state, cx| {
            state.set_items(filtered_items, cx);
        });
    }
}

fn filter_tree_items(items: &[TreeItem], query: &str) -> Vec<TreeItem> {
    items.iter()
        .filter_map(|item| {
            if item.label.to_lowercase().contains(&query.to_lowercase()) {
                Some(item.clone().expanded(true)) // Auto-expand matches
            } else {
                // Check if any children match
                let filtered_children = filter_tree_items(&item.children, query);
                if !filtered_children.is_empty() {
                    Some(item.clone()
                        .children(filtered_children)
                        .expanded(true))
                } else {
                    None
                }
            }
        })
        .collect()
}
```

## Keyboard Navigation

The Tree component supports comprehensive keyboard navigation:

| Key     | Action                                    |
| ------- | ----------------------------------------- |
| `↑`     | Select previous item                      |
| `↓`     | Select next item                          |
| `←`     | Collapse current folder or move to parent |
| `→`     | Expand current folder                     |
| `Home` / `End` | Select the first or last visible item, skipping disabled items |
| `Shift` + `↑/↓` | Extend the selection (with `multiple(true)`) |
| `⌘A` / `Ctrl+A` | Select every entry, including those in collapsed folders (with `multiple(true)`) |
| `Enter` | Toggle expand/collapse for folders        |
| Letters | Select the next visible item whose label starts with them, skipping disabled items |
| `Space` | Custom action (configurable)              |

```rust
// Custom keyboard handling
tree(&tree_state)
    .key_context("MyTree")
    .on_action(cx.listener(|this, action: &MyCustomAction, _, cx| {
        // Handle custom actions
    }))
```

Type a letter to go to the next item that starts with it, and the same letter
again for the one after. Letters typed less than a second apart are matched
together, so `r` `e` finds `README.md`. The match is against `TreeItem::label`
and ignores case.

### Showing keyboard focus

The selected item is where the arrow keys move from, whether or not the tree
has keyboard focus. `TreeState` is `Focusable`, so a view can tell the two
apart, for example to draw a focus ring only while the tree is focused:

```rust
let focused = tree_state.read(cx).focus_handle(cx).contains_focused(window, cx);
```

## Scroll bounce

```rust
Tree::new(&state, render_item).scroll_bounce(true)
```

`scroll_bounce(true)` lets overflowing vertical content stretch at its ends and
spring back with precise pixel scrolling, such as a trackpad or Magic Mouse
on macOS. Ordinary mouse wheels use line scrolling and do not bounce. A new
precise gesture or reversed precise scroll takes over the return; ordinary
wheel input cancels it and scrolls normally. The logical scroll position remains clamped,
and scrollbars stay fixed. Content that fits does not bounce. It is enabled by default on iOS, Android and macOS, whose own scroll views bounce, and disabled elsewhere. Reduced motion disables displacement.
