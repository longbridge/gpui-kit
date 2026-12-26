use crate::common;
use std::ops::Range;

use gpui_kit::component::{
    IndexPath,
    button::Button,
    list::{List, ListDelegate, ListItem, ListState},
    menu::{ContextMenuExt, PopupMenu},
    sidebar::{Sidebar, SidebarGroup, SidebarItem, SidebarMenu, SidebarMenuItem},
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableSelection, TableState},
    tree::{Tree, TreeItem, TreeState},
};
use gpui_kit::test::{ClickOptions, TestSupportExt, TestWindowExt};
use gpui_kit::{
    App, AppContext, Context, Entity, Focusable, Modifiers, TestAppContext, Window, div, point,
    prelude::*, px, size,
};

#[gpui_kit::test]
fn sidebar_menu_navigates_and_activates_with_one_tab_stop(cx: &mut TestAppContext) {
    use gpui_kit::{ClickEvent, KeyboardButton};

    struct SidebarNavigation {
        activations: Vec<(&'static str, KeyboardButton)>,
    }

    impl Render for SidebarNavigation {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let item = |label| {
                SidebarMenuItem::new(label).on_click(cx.listener(
                    move |this, event: &ClickEvent, _, _| {
                        if let ClickEvent::Keyboard(event) = event {
                            this.activations.push((label, event.button));
                            assert!(event.bounds.size.height > px(0.));
                        }
                    },
                ))
            };
            div()
                .flex_col()
                .child(Button::new("before").label("Before"))
                .child(
                    SidebarMenu::new()
                        .child(item("Disabled").disable(true))
                        .child(item("Projects").children([item("Overview")]))
                        .child(item("Inbox"))
                        .render("sidebar-menu", window, cx),
                )
                .child(Button::new("after").label("After"))
        }
    }

    cx.update(gpui_kit::init);
    let (handle, content) = common::open_window(cx, Some(size(px(320.), px(400.))), |_, cx| {
        cx.new(|_| SidebarNavigation {
            activations: Vec::new(),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        let expect_active_item = |window: &Window, label: &str| {
            if window.is_a11y_active() {
                let json = window.debug_a11y_tree_json().expect("accessibility tree");
                let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
                let active = tree["active_descendant_focus"]
                    .as_str()
                    .expect("focused tree item");
                assert_eq!(tree["nodes"][active]["aria"]["label"], label);
            }
        };

        window.render_frame(cx);
        window.press("tab", cx);
        assert_eq!(window.find("before").focused(), Some(true));
        window.press("tab", cx);
        assert_eq!(window.find("sidebar-menu").focused(), Some(true));
        expect_active_item(window, "Projects");

        window.press("right", cx);
        let projects_expanded = |window: &Window| {
            window
                .find_all("sidebar-item")
                .into_iter()
                .find(|row| row.label() == Some("Projects"))
                .unwrap()
                .expanded()
        };
        assert_eq!(projects_expanded(window), Some(true));
        window.press("right", cx);
        expect_active_item(window, "Overview");
        window.press("enter", cx);
        window.press("left", cx);
        window.press("left", cx);
        assert_eq!(projects_expanded(window), Some(false));
        window.press("down", cx);
        expect_active_item(window, "Inbox");
        window.press("space", cx);
        assert_eq!(
            content.read(cx).activations,
            [
                ("Overview", KeyboardButton::Enter),
                ("Inbox", KeyboardButton::Space),
            ],
        );

        window.press("tab", cx);
        assert_eq!(window.find("after").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("sidebar-menu").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("before").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_menu_keeps_keyboard_focus_on_an_item_by_its_id(cx: &mut TestAppContext) {
    use gpui_kit::ClickEvent;

    struct Accounts {
        items: Vec<&'static str>,
        activations: Vec<&'static str>,
    }

    impl Render for Accounts {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            SidebarMenu::new()
                .children(self.items.iter().map(|&label| {
                    SidebarMenuItem::new(label).id(label).on_click(cx.listener(
                        move |this, event: &ClickEvent, _, _| {
                            if let ClickEvent::Keyboard(_) = event {
                                this.activations.push(label);
                            }
                        },
                    ))
                }))
                .render("sidebar-menu", window, cx)
        }
    }

    cx.update(gpui_kit::init);
    let (handle, content) = common::open_window(cx, Some(size(px(320.), px(400.))), |_, cx| {
        cx.new(|_| Accounts {
            items: vec!["Alice", "Bob", "Carol"],
            activations: Vec::new(),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("tab", cx);
        window.press("down", cx);
        window.press("down", cx);

        // An item comes in above the focused one, which moves down a place.
        content.update(cx, |accounts, cx| {
            accounts.items.insert(0, "Dave");
            cx.notify();
        });
        window.render_frame(cx);
        window.press("enter", cx);
        assert_eq!(content.read(cx).activations, ["Carol"]);
    })
    .unwrap();
}

struct GroupedLists {
    add_button: bool,
    activations: Vec<&'static str>,
}

impl Render for GroupedLists {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::ClickEvent;

        let menu = |labels: [&'static str; 2]| {
            SidebarMenu::new().children(labels.map(|label| {
                SidebarMenuItem::new(label).on_click(cx.listener(
                    move |this, event: &ClickEvent, _, _| {
                        if let ClickEvent::Keyboard(_) = event {
                            this.activations.push(label);
                        }
                    },
                ))
            }))
        };
        let shared = SidebarGroup::new("Shared").child(menu(["B1", "B2"]));
        let shared = if self.add_button {
            shared.suffix(|_, _| Button::new("add").label("Add"))
        } else {
            shared
        };
        div()
            .flex()
            .size_full()
            .child(Button::new("before").label("Before"))
            .child(
                Sidebar::new("sidebar")
                    .child(SidebarGroup::new("My lists").child(menu(["A1", "A2"])))
                    .child(shared),
            )
            .child(Button::new("after").label("After"))
    }
}

fn open_grouped_lists(
    cx: &mut TestAppContext,
    add_button: bool,
) -> (gpui_kit::AnyWindowHandle, Entity<GroupedLists>) {
    cx.update(gpui_kit::init);
    let (handle, content) = common::open_window(cx, Some(size(px(640.), px(400.))), |_, cx| {
        cx.new(|_| GroupedLists {
            add_button,
            activations: Vec::new(),
        })
    });
    (handle.into(), content)
}

/// The row with the keyboard focus, as the one Enter activates.
fn focused_row(window: &mut Window, content: &Entity<GroupedLists>, cx: &mut App) -> &'static str {
    window.press("enter", cx);
    content
        .read(cx)
        .activations
        .last()
        .copied()
        .expect("a row has the focus")
}

#[gpui_kit::test]
fn sidebar_moves_through_all_groups_with_one_tab_stop(cx: &mut TestAppContext) {
    let (handle, content) = open_grouped_lists(cx, false);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("tab", cx);
        assert_eq!(window.find("before").focused(), Some(true));
        window.press("tab", cx);
        assert_eq!(focused_row(window, &content, cx), "A1");

        window.press("down", cx);
        assert_eq!(focused_row(window, &content, cx), "A2");
        window.press("down", cx);
        assert_eq!(
            focused_row(window, &content, cx),
            "B1",
            "Down moves on to the next group"
        );
        window.press("up", cx);
        assert_eq!(focused_row(window, &content, cx), "A2");
        window.press("end", cx);
        assert_eq!(focused_row(window, &content, cx), "B2");
        window.press("home", cx);
        assert_eq!(focused_row(window, &content, cx), "A1");

        window.press("end", cx);
        window.press("tab", cx);
        assert_eq!(
            window.find("after").focused(),
            Some(true),
            "the sidebar is one Tab stop"
        );
        window.press("shift-tab", cx);
        assert_eq!(focused_row(window, &content, cx), "B2");
        window.press("shift-tab", cx);
        assert_eq!(window.find("before").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_group_header_buttons_keep_their_tab_stop(cx: &mut TestAppContext) {
    let (handle, content) = open_grouped_lists(cx, true);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("tab", cx);
        window.press("tab", cx);
        assert_eq!(focused_row(window, &content, cx), "A1");
        window.press("tab", cx);
        assert_eq!(window.find("add").focused(), Some(true));
        window.press("tab", cx);
        assert_eq!(window.find("after").focused(), Some(true));

        // The rows' Tab stop follows the focused row into the second group,
        // past the button in its header.
        window.press("shift-tab", cx);
        window.press("shift-tab", cx);
        window.press("end", cx);
        assert_eq!(focused_row(window, &content, cx), "B2");
        window.press("shift-tab", cx);
        assert_eq!(window.find("add").focused(), Some(true));
        window.press("tab", cx);
        assert_eq!(focused_row(window, &content, cx), "B2");
        window.press("tab", cx);
        assert_eq!(window.find("after").focused(), Some(true));
    })
    .unwrap();
}

struct Files {
    tree: Entity<TreeState>,
}
impl Render for Files {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(Tree::new(&self.tree, |ix, entry, _, _, _| {
                ListItem::new(("file", ix)).child(entry.item().label.clone())
            }))
    }
}
#[gpui_kit::test]
fn tree_pointer_and_keyboard_expand_collapse_and_select_nodes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(480.), px(320.))), |window, cx| {
        cx.new(|cx| {
            let tree = cx.new(|cx| {
                TreeState::new(cx).items(vec![
                    TreeItem::new("src", "src").child(TreeItem::new("main", "main.rs")),
                    TreeItem::new("tests", "tests"),
                ])
            });
            tree.update(cx, |tree, cx| tree.focus(window, cx));
            Files { tree }
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(0usize).expanded(), Some(false));
        window.click(0usize, cx);
        assert_eq!(window.find(0usize).expanded(), Some(true));
        assert_eq!(window.find(1usize).label(), Some("main.rs"));
        assert!(window.find(1usize).bounds().top() >= window.find(0usize).bounds().bottom());
        window.press("left", cx);
        assert_eq!(window.find(0usize).expanded(), Some(false));
        assert_eq!(window.find(1usize).label(), Some("tests"));
        window.press("right", cx);
        window.press("down", cx);
        assert_eq!(window.find(1usize).selected(), Some(true));
        assert_eq!(window.find(0usize).selected(), Some(false));
    })
    .unwrap();
}

fn table_cell_id(row_ix: usize, col_ix: usize) -> gpui_kit::ElementId {
    gpui_kit::ElementId::from(("table-cell", ((row_ix as u64) << 32) | (col_ix as u64)))
}

struct Rows;
impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        2
    }
    fn rows_count(&self, _: &App) -> usize {
        200
    }
    fn column(&self, ix: usize, _: &App) -> Column {
        Column::new(
            format!("column-{ix}"),
            if ix == 0 { "Name" } else { "Status" },
        )
        .width(px(180.))
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(format!("{row}:{col}"))
    }
    fn cell_text(&self, row: usize, col: usize, _: &App) -> String {
        format!("{row}:{col}")
    }
}
struct Records {
    table: Entity<TableState<Rows>>,
}
impl Render for Records {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(DataTable::new(&self.table))
    }
}

#[gpui_kit::test]
fn table_copies_the_selected_cells(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
        cx.new(|cx| Records {
            table: cx.new(|cx| {
                TableState::new(Rows, window, cx)
                    .multiple(true)
                    .cell_selectable(true)
            }),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(table_cell_id(1, 0), cx);
        window.press("shift-right", cx);
        window.press("shift-down", cx);
        window.press("secondary-c", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("1:0\t1:1\n2:0\t2:1"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_selection_getters_follow_the_active_mode(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, handle_content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| Records {
                table: cx.new(|cx| TableState::new(Rows, window, cx).cell_selectable(true)),
            })
        });
    cx.update_window(handle.into(), |_root, _, cx| {
        let table = handle_content.clone().read(cx).table.clone();
        table.update(cx, |table, cx| {
            let selection = |table: &TableState<Rows>| {
                (
                    table.selection(),
                    table.selected_row(),
                    table.selected_col(),
                    table.selected_cell(),
                )
            };
            assert_eq!(selection(table), (TableSelection::None, None, None, None));
            table.set_selected_cell(5, 1, cx);
            assert_eq!(
                selection(table),
                (TableSelection::Cell(5, 1), None, None, Some((5, 1)))
            );
            table.set_selected_row(3, cx);
            assert_eq!(
                selection(table),
                (TableSelection::Row(3), Some(3), None, None)
            );
            table.set_selected_cell(4, 0, cx);
            assert_eq!(
                selection(table),
                (TableSelection::Cell(4, 0), None, None, Some((4, 0)))
            );
            table.set_selected_col(1, cx);
            assert_eq!(
                selection(table),
                (TableSelection::Column(1), None, Some(1), None)
            );
            table.set_selected_row(2, cx);
            assert_eq!(
                selection(table),
                (TableSelection::Row(2), Some(2), None, None)
            );
            table.set_selected_col(0, cx);
            assert_eq!(
                selection(table),
                (TableSelection::Column(0), None, Some(0), None)
            );
            table.set_selected_cell(1, 1, cx);
            assert_eq!(
                selection(table),
                (TableSelection::Cell(1, 1), None, None, Some((1, 1)))
            );
            table.clear_selection(cx);
            assert_eq!(selection(table), (TableSelection::None, None, None, None));

            // `set_selection` round-trips through `selection()`.
            for value in [
                TableSelection::Row(7),
                TableSelection::Column(1),
                TableSelection::Cell(3, 0),
                TableSelection::None,
            ] {
                table.set_selection(value, cx);
                assert_eq!(table.selection(), value);
            }
            assert_eq!(selection(table), (TableSelection::None, None, None, None));
        });
    })
    .unwrap();
}

/// `Rows`, with each cell's text also given to assistive technology.
struct LabelledRows;
impl TableDelegate for LabelledRows {
    fn columns_count(&self, cx: &App) -> usize {
        Rows.columns_count(cx)
    }
    fn rows_count(&self, cx: &App) -> usize {
        Rows.rows_count(cx)
    }
    fn column(&self, ix: usize, cx: &App) -> Column {
        Rows.column(ix, cx)
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(format!("{row}:{col}"))
    }
    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<gpui_kit::SharedString> {
        Some(format!("{row}:{col}").into())
    }
}
struct LabelledRecords {
    table: Entity<TableState<LabelledRows>>,
}
impl Render for LabelledRecords {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(DataTable::new(&self.table))
    }
}

/// Plain text in a cell is invisible to a screen reader, so the table exposes
/// its own structure: a grid, column headers named after their columns, and
/// cells named by the delegate.
#[gpui_kit::test]
fn table_exposes_its_header_and_cells_to_assistive_technology(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
        cx.new(|cx| LabelledRecords {
            table: cx.new(|cx| TableState::new(LabelledRows, window, cx)),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("table").role(), Some(gpui_kit::Role::Grid));
        for (ix, name) in ["Name", "Status"].into_iter().enumerate() {
            let header = window.find(("col-header", ix));
            assert_eq!(header.role(), Some(gpui_kit::Role::ColumnHeader));
            assert_eq!(header.label(), Some(name));
        }
        let cell = window.find(table_cell_id(3, 1));
        assert_eq!(cell.role(), Some(gpui_kit::Role::Cell));
        assert_eq!(cell.label(), Some("3:1"));
    })
    .unwrap();
}

/// A row's text is in its cells, so each row is named after them, and a screen
/// reader moving through the rows reads more than "row". A table whose cells
/// have no labels leaves its rows unnamed.
#[gpui_kit::test]
fn table_rows_are_named_after_their_cells(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (labelled, _) = common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
        cx.new(|cx| LabelledRecords {
            table: cx.new(|cx| TableState::new(LabelledRows, window, cx)),
        })
    });
    let (plain, _) = common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
        cx.new(|cx| Records {
            table: cx.new(|cx| TableState::new(Rows, window, cx)),
        })
    });
    cx.update_window(labelled.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = window.find(("row", 3usize));
        assert_eq!(row.role(), Some(gpui_kit::Role::Row));
        assert_eq!(row.label(), Some("3:0, 3:1"));
    })
    .unwrap();
    cx.update_window(plain.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = window.find(("row", 3usize));
        assert_eq!(row.role(), Some(gpui_kit::Role::Row));
        assert_eq!(row.label(), None);
    })
    .unwrap();
}

/// The grid is the element that holds the keyboard focus, so a screen reader
/// is told the grid has the focus, not the window, and follows the arrows.
#[gpui_kit::test]
fn a_focused_table_is_its_named_grid(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| NamedRecords {
                table: cx.new(|cx| TableState::new(LabelledRows, window, cx)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        let focus = content.read(cx).table.focus_handle(cx);
        window.focus(&focus, cx);
        window.render_frame(cx);
        let table = window.find("table");
        assert_eq!(table.role(), Some(gpui_kit::Role::Grid));
        assert_eq!(table.label(), Some("Records"));
        assert_eq!(table.focused(), Some(true));
        assert_eq!(window.find("table-inner").role(), None);
    })
    .unwrap();
}

struct TableBetweenButtons {
    table: Entity<TableState<Rows>>,
}
impl Render for TableBetweenButtons {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(Button::new("before").label("Before"))
            .child(div().h(px(200.)).child(DataTable::new(&self.table)))
            .child(Button::new("after").label("After"))
    }
}

/// The table is one tab stop: Tab and Shift+Tab leave it, and the arrow keys
/// keep moving inside it, in both row and cell selection.
#[gpui_kit::test]
fn tab_moves_focus_through_a_table_as_one_stop(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for cell_selectable in [false, true] {
        let (handle, content) =
            common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
                cx.new(|cx| TableBetweenButtons {
                    table: cx.new(|cx| {
                        TableState::new(Rows, window, cx).cell_selectable(cell_selectable)
                    }),
                })
            });
        let table = cx
            .update_window(handle.into(), |_, _, cx| content.read(cx).table.clone())
            .unwrap();
        let press_and_expect =
            |key: &'static str, expected: &'static str, cx: &mut TestAppContext| {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.press(key, cx);
                    window.render_frame(cx);
                    assert_eq!(
                        window.find(expected).focused(),
                        Some(true),
                        "{key} should focus {expected} (cell_selectable: {cell_selectable})",
                    );
                })
                .unwrap();
                cx.run_until_parked();
            };

        cx.update_window(handle.into(), |_, window, cx| {
            let focus = table.focus_handle(cx);
            window.focus(&focus, cx);
            if cell_selectable {
                table.update(cx, |table, cx| table.set_selected_cell(0, 0, cx));
            }
            window.render_frame(cx);
        })
        .unwrap();
        press_and_expect("shift-tab", "before", cx);
        press_and_expect("tab", "table", cx);
        press_and_expect("right", "table", cx);
        let selection = cx
            .update_window(handle.into(), |_, _, cx| {
                let table = table.read(cx);
                (table.selected_cell(), table.selected_col())
            })
            .unwrap();
        if cell_selectable {
            assert_eq!(selection.0, Some((0, 1)));
        } else {
            assert_eq!(selection.1, Some(1));
        }
        press_and_expect("tab", "after", cx);
        press_and_expect("shift-tab", "table", cx);
    }
}

struct NamedRecords {
    table: Entity<TableState<LabelledRows>>,
}
impl Render for NamedRecords {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(DataTable::new(&self.table).accessibility_label("Records"))
    }
}

/// Four 300 px columns, wider together than the table that shows them.
struct WideRows;
impl TableDelegate for WideRows {
    fn columns_count(&self, _: &App) -> usize {
        4
    }
    fn rows_count(&self, _: &App) -> usize {
        3
    }
    fn column(&self, ix: usize, _: &App) -> Column {
        Column::new(format!("column-{ix}"), format!("Column {ix}")).width(px(300.))
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(format!("{row}:{col}"))
    }
}
struct WideRecords {
    table: Entity<TableState<WideRows>>,
}
impl Render for WideRecords {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(DataTable::new(&self.table))
    }
}

/// A column narrowed while the table is scrolled to its right end loses as
/// much width as the pointer moves, though the scroll clamps as the columns
/// narrow and moves the column's left edge.
#[gpui_kit::test]
fn resizing_a_column_in_a_scrolled_table_follows_the_pointer(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;
    cx.update(gpui_kit::init);
    let (handle, content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| WideRecords {
                table: cx.new(|cx| TableState::new(WideRows, window, cx)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let table = content.read(cx).table.clone();
        let scroll = table.read(cx).horizontal_scroll_handle.clone();
        scroll.set_offset(point(-scroll.max_offset().x, px(0.)));
        window.render_frame(cx);

        let edge = window.find(("col-header", 2usize)).bounds();
        let start = point(edge.right() - px(1.), edge.center().y);
        let mouse_move = |position, pressed_button| gpui_kit::MouseMoveEvent {
            position,
            pressed_button,
            modifiers: Default::default(),
        };
        window.dispatch_event(mouse_move(start, None).to_platform_input(), cx);
        window.render_frame(cx);
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: start,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        for step in 1..=10 {
            let position = start - point(px(10. * step as f32), px(0.));
            window.dispatch_event(
                mouse_move(position, Some(gpui_kit::MouseButton::Left)).to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        }
        window.dispatch_event(
            gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position: start - point(px(100.), px(0.)),
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);

        assert_eq!(table.read(cx).col_width(2), Some(px(200.)));
        // Shrinking at the right edge clamps the scroll offset and keeps
        // visible body cells aligned with their column headers.
        assert!(scroll.offset().x >= -scroll.max_offset().x);
        for col_ix in [2usize, 3] {
            let header = window.find(("col-header", col_ix)).bounds();
            let cell = window.find(table_cell_id(0, col_ix)).bounds();
            assert_eq!(cell.left(), header.left(), "col {col_ix} left mismatch");
            assert_eq!(
                cell.size.width, header.size.width,
                "col {col_ix} width mismatch"
            );
        }
    })
    .unwrap();
}

/// A second press can begin a resize when the delegate cannot fit the column.
#[gpui_kit::test]
fn dragging_after_an_unavailable_column_fit_resizes(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;
    cx.update(gpui_kit::init);
    let (handle, content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| WideRecords {
                table: cx.new(|cx| TableState::new(WideRows, window, cx)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let table = content.read(cx).table.clone();
        let header = window.find(("col-header", 0usize)).bounds();
        let start = point(header.right() - px(1.), header.center().y);
        let mouse_move = |position, pressed_button| gpui_kit::MouseMoveEvent {
            position,
            pressed_button,
            modifiers: Default::default(),
        };
        window.dispatch_event(mouse_move(start, None).to_platform_input(), cx);
        window.render_frame(cx);
        for click_count in 1..=2 {
            window.dispatch_event(
                gpui_kit::MouseDownEvent {
                    button: gpui_kit::MouseButton::Left,
                    position: start,
                    modifiers: Default::default(),
                    click_count,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            if click_count == 1 {
                window.dispatch_event(
                    gpui_kit::MouseUpEvent {
                        button: gpui_kit::MouseButton::Left,
                        position: start,
                        modifiers: Default::default(),
                        click_count,
                    }
                    .to_platform_input(),
                    cx,
                );
            }
        }
        let end = start + point(px(40.), px(0.));
        for step in 1..=4 {
            let position = start + point(px(10. * step as f32), px(0.));
            window.dispatch_event(
                mouse_move(position, Some(gpui_kit::MouseButton::Left)).to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        }
        window.dispatch_event(
            gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position: end,
                modifiers: Default::default(),
                click_count: 2,
            }
            .to_platform_input(),
            cx,
        );
        assert_eq!(table.read(cx).col_width(0), Some(px(340.)));
    })
    .unwrap();
}

/// In cell selection mode each cell is a grid cell that reports whether it is
/// selected, which is how a screen reader learns the selection.
#[gpui_kit::test]
fn selectable_cells_report_their_selection(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| LabelledRecords {
                table: cx.new(|cx| TableState::new(LabelledRows, window, cx).cell_selectable(true)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        let table = content.read(cx).table.clone();
        table.update(cx, |table, cx| table.set_selected_cell(2, 1, cx));
        window.render_frame(cx);
        let selected = window.find(table_cell_id(2, 1));
        assert_eq!(selected.role(), Some(gpui_kit::Role::GridCell));
        assert_eq!(selected.selected(), Some(true));
        assert_eq!(window.find(table_cell_id(2, 0)).selected(), Some(false));
    })
    .unwrap();
}

struct RecordsBelowLabel {
    table: Entity<TableState<Rows>>,
}
impl Render for RecordsBelowLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(
                div()
                    .id("outside")
                    .test_support()
                    .h(px(40.))
                    .child("outside"),
            )
            .child(div().h(px(280.)).child(DataTable::new(&self.table)))
    }
}

/// Right clicks the first cell of `row`, past the row header; the cells
/// themselves are not observed.
fn right_click_row(window: &mut Window, row: usize, cx: &mut App) {
    let position = window.find(("row", row)).bounds().origin + point(px(100.), px(5.));
    right_click_at(window, position, cx);
}

fn right_click_at(window: &mut Window, position: gpui_kit::Point<gpui_kit::Pixels>, cx: &mut App) {
    use gpui_kit::InputEvent as _;
    window.dispatch_event(
        gpui_kit::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Default::default(),
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
    window.dispatch_event(
        gpui_kit::MouseDownEvent {
            button: gpui_kit::MouseButton::Right,
            position,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        }
        .to_platform_input(),
        cx,
    );
    window.dispatch_event(
        gpui_kit::MouseUpEvent {
            button: gpui_kit::MouseButton::Right,
            position,
            modifiers: Default::default(),
            click_count: 1,
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
}

/// Rows whose second cell selects its row on mouse down.
struct RowsSelectedOnPress;
impl TableDelegate for RowsSelectedOnPress {
    fn columns_count(&self, _: &App) -> usize {
        2
    }
    fn rows_count(&self, _: &App) -> usize {
        3
    }
    fn column(&self, ix: usize, _: &App) -> Column {
        Column::new(format!("column-{ix}"), format!("Column {ix}")).width(px(180.))
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().size_full().when(col == 1, |this| {
            this.on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(move |table, _, _, cx| table.set_selected_row(row, cx)),
            )
        })
    }
}
struct PressRecords {
    table: Entity<TableState<RowsSelectedOnPress>>,
}
impl Render for PressRecords {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(DataTable::new(&self.table))
    }
}
fn open_press_records(
    cx: &mut TestAppContext,
    cell_selectable: bool,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<TableState<RowsSelectedOnPress>>,
) {
    cx.update(gpui_kit::init);
    let (handle, content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), move |window, cx| {
            cx.new(|cx| PressRecords {
                table: cx.new(|cx| {
                    TableState::new(RowsSelectedOnPress, window, cx)
                        .cell_selectable(cell_selectable)
                }),
            })
        });
    let table = cx
        .update_window(handle.into(), |_, _, cx| content.read(cx).table.clone())
        .unwrap();
    (handle.into(), table)
}

#[gpui_kit::test]
fn table_keeps_focus_when_a_cell_selects_its_row_on_mouse_down(cx: &mut TestAppContext) {
    let (handle, table) = open_press_records(cx, false);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Inside the second cell, past the row header and the first column.
        window.click_at(("row", 1usize), point(px(260.), px(5.)), cx);
        assert_eq!(table.read(cx).selected_row(), Some(1));
        assert!(table.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_row_header_click_selects_its_row_once(cx: &mut TestAppContext) {
    let (handle, table) = open_press_records(cx, true);
    let selected = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    cx.update(|cx| {
        let selected = selected.clone();
        cx.subscribe(&table, move |_, event: &TableEvent, _| {
            if let TableEvent::SelectRow(row) = event {
                selected.borrow_mut().push(*row);
            }
        })
        .detach();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // The row header is the narrow column before the cells.
        window.click_at(("row", 2usize), point(px(6.), px(5.)), cx);
        assert_eq!(table.read(cx).selected_row(), Some(2));
    })
    .unwrap();
    assert_eq!(*selected.borrow(), [2]);
}

#[gpui_kit::test]
fn table_forgets_a_right_clicked_cell_on_the_next_click(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, handle_content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| RecordsBelowLabel {
                table: cx.new(|cx| TableState::new(Rows, window, cx).cell_selectable(true)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        let table = handle_content.clone().read(cx).table.clone();
        window.render_frame(cx);

        right_click_row(window, 1, cx);
        assert_eq!(table.read(cx).right_clicked_cell(), Some((1, 0)));
        window.click_at(("row", 2usize), point(px(100.), px(5.)), cx);
        assert_eq!(
            table.read(cx).right_clicked_cell(),
            None,
            "selecting another cell must clear the right-click outline"
        );

        right_click_row(window, 1, cx);
        assert_eq!(table.read(cx).right_clicked_cell(), Some((1, 0)));
        window.click("outside", cx);
        assert_eq!(
            table.read(cx).right_clicked_cell(),
            None,
            "a click outside the table must clear the right-click outline"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_retains_navigation_positions_when_selection_mode_changes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, handle_content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| Records {
                table: cx.new(|cx| TableState::new(Rows, window, cx)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        let table = handle_content.clone().read(cx).table.clone();
        table.focus_handle(cx).focus(window, cx);
        table.update(cx, |table, cx| {
            table.set_selected_row(5, cx);
            table.set_selected_col(0, cx);
        });
        window.render_frame(cx);
        window.press("down", cx);
        assert_eq!(table.read(cx).selected_row(), Some(6));
        assert_eq!(table.read(cx).selected_col(), None);
        window.press("right", cx);
        assert_eq!(table.read(cx).selected_col(), Some(1));
        assert_eq!(table.read(cx).selected_row(), None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_home_and_end_select_the_first_and_last_row(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, handle_content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| Records {
                table: cx.new(|cx| TableState::new(Rows, window, cx)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        let table = handle_content.clone().read(cx).table.clone();
        window.render_frame(cx);
        window.click(("row", 1usize), cx);
        window.press("end", cx);
        assert_eq!(table.read(cx).selected_row(), Some(199));
        window.press("home", cx);
        assert_eq!(table.read(cx).selected_row(), Some(0));

        // A selected column still moves to the first or last column.
        table.update(cx, |table, cx| table.set_selected_col(0, cx));
        window.press("end", cx);
        assert_eq!(table.read(cx).selected_col(), Some(1));
    })
    .unwrap();

    // Without selectable rows, Home and End move the column as before.
    let (handle, handle_content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| Records {
                table: cx.new(|cx| TableState::new(Rows, window, cx).row_selectable(false)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        let table = handle_content.clone().read(cx).table.clone();
        table.focus_handle(cx).focus(window, cx);
        window.render_frame(cx);
        window.press("end", cx);
        assert_eq!(table.read(cx).selected_col(), Some(1));
        assert_eq!(table.read(cx).selected_row(), None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_selects_rows_and_keyboard_scrolls_virtualized_content(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
        cx.new(|cx| Records {
            table: cx.new(|cx| TableState::new(Rows, window, cx).row_selectable(true)),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("row", 150usize)).is_none());
        window.click(("row", 1usize), cx);
        assert_eq!(window.find(("row", 1usize)).selected(), Some(true));
        window.press("down", cx);
        assert_eq!(window.find(("row", 2usize)).selected(), Some(true));
        let viewport = window.find("table").bounds();
        for _ in 0..30 {
            window.press("down", cx);
        }
        let selected = window.find(("row", 32usize));
        assert_eq!(selected.selected(), Some(true));
        assert!(selected.bounds().top() >= viewport.top());
        assert!(selected.bounds().bottom() <= viewport.bottom());
        assert!(window.try_find(("row", 1usize)).is_none());
        window.scroll(
            "table",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(2000.))),
            cx,
        );
        assert!(window.find(("row", 1usize)).visible());
        assert!(window.try_find(("row", 32usize)).is_none());
    })
    .unwrap();
}
#[gpui_kit::test]
fn table_keyboard_leaves_rows_unselected_when_rows_are_not_selectable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, handle_content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| Records {
                table: cx.new(|cx| TableState::new(Rows, window, cx).row_selectable(false)),
            })
        });
    let table = cx
        .update_window(handle.into(), |_root, _, cx| {
            handle_content.clone().read(cx).table.clone()
        })
        .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("row", 1usize), cx);
        assert!(table.focus_handle(cx).is_focused(window));
        assert_eq!(table.read(cx).selected_row(), None);
        for key in ["down", "down", "pagedown", "up", "pageup"] {
            window.press(key, cx);
            assert_eq!(
                table.read(cx).selected_row(),
                None,
                "`{key}` moved the row selection"
            );
            assert_eq!(window.find(("row", 0usize)).selected(), Some(false));
        }
        assert!(window.find(("row", 0usize)).visible());
    })
    .unwrap();
}

/// A table recording the visible row and column ranges it reports to its delegate.
struct TableProbe {
    rows_count: usize,
    columns_count: usize,
    left_columns_count: usize,
    right_columns_count: usize,
    visible_row_ranges: Vec<Range<usize>>,
    visible_column_ranges: Vec<Range<usize>>,
}
impl TableProbe {
    fn new(rows_count: usize) -> Self {
        Self {
            rows_count,
            columns_count: 2,
            left_columns_count: 0,
            right_columns_count: 0,
            visible_row_ranges: Vec::new(),
            visible_column_ranges: Vec::new(),
        }
    }
}
impl TableDelegate for TableProbe {
    fn columns_count(&self, _: &App) -> usize {
        self.columns_count
    }
    fn rows_count(&self, _: &App) -> usize {
        self.rows_count
    }
    fn column(&self, col_ix: usize, _: &App) -> Column {
        Column::new(format!("column-{col_ix}"), format!("Column {col_ix}"))
            .width(px(180.))
            .when(col_ix < self.left_columns_count, |column| {
                column.fixed_left()
            })
            .when(
                col_ix + self.right_columns_count >= self.columns_count,
                |column| column.fixed_right(),
            )
    }
    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(format!("{row_ix}:{col_ix}"))
    }
    fn visible_rows_changed(
        &mut self,
        visible_range: Range<usize>,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) {
        self.visible_row_ranges.push(visible_range);
    }

    fn visible_columns_changed(
        &mut self,
        visible_range: Range<usize>,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) {
        self.visible_column_ranges.push(visible_range);
    }
}
struct TableProbeView {
    table: Entity<TableState<TableProbe>>,
    stripe: bool,
}
impl Render for TableProbeView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(DataTable::new(&self.table).stripe(self.stripe))
    }
}
fn open_table_probe(
    cx: &mut TestAppContext,
    rows_count: usize,
    stripe: bool,
) -> (gpui_kit::AnyWindowHandle, Entity<TableState<TableProbe>>) {
    open_table_probe_with_delegate(cx, TableProbe::new(rows_count), stripe)
}

fn open_table_probe_with_delegate(
    cx: &mut TestAppContext,
    delegate: TableProbe,
    stripe: bool,
) -> (gpui_kit::AnyWindowHandle, Entity<TableState<TableProbe>>) {
    cx.update(gpui_kit::init);
    let (handle, content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), move |window, cx| {
            cx.new(|cx| TableProbeView {
                table: cx.new(|cx| TableState::new(delegate, window, cx)),
                stripe,
            })
        });
    let table = cx
        .update_window(handle.into(), |_, _, cx| content.read(cx).table.clone())
        .unwrap();
    (handle.into(), table)
}

#[gpui_kit::test]
fn table_reports_one_row_and_empty_visible_ranges(cx: &mut TestAppContext) {
    let (handle, table) = open_table_probe(cx, 1, false);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            table.read(cx).delegate().visible_row_ranges.last(),
            Some(&(0..1))
        );

        table.update(cx, |table, cx| {
            table.delegate_mut().rows_count = 0;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            table.read(cx).delegate().visible_row_ranges.last(),
            Some(&(0..0))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_visible_range_stops_at_the_last_row_under_stripe_filler(cx: &mut TestAppContext) {
    let (handle, table) = open_table_probe(cx, 3, true);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let reported = table.read(cx).delegate().visible_row_ranges.clone();
        assert!(!reported.is_empty());
        assert!(
            reported.iter().all(|range| range.end <= 3),
            "reported past the last row: {reported:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_reports_one_scrollable_column_with_and_without_fixed_columns(cx: &mut TestAppContext) {
    for left_columns_count in [0, 1] {
        let delegate = TableProbe {
            columns_count: left_columns_count + 1,
            left_columns_count,
            ..TableProbe::new(3)
        };
        let (handle, table) = open_table_probe_with_delegate(cx, delegate, false);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let state = table.read(cx);
            // Column ranges are relative to the scrollable columns, excluding
            // the fixed prefix. Repeated row rendering reports a change once.
            assert_eq!(state.delegate().visible_column_ranges, vec![0..1]);
            assert_eq!(state.visible_range().cols(), &(0..1));

            window.render_frame(cx);
            assert_eq!(table.read(cx).delegate().visible_column_ranges, vec![0..1]);
        })
        .unwrap();
    }
}

/// Right-fixed columns stay at the right edge while the columns between the
/// fixed ones scroll, and are left out of the scrollable column ranges.
#[gpui_kit::test]
fn table_pins_right_fixed_columns_while_scrolling(cx: &mut TestAppContext) {
    let delegate = TableProbe {
        columns_count: 8,
        left_columns_count: 1,
        right_columns_count: 1,
        ..TableProbe::new(3)
    };
    let (handle, table) = open_table_probe_with_delegate(cx, delegate, false);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let left_cell = window.find(table_cell_id(0, 0)).bounds();
        let right_cell = window.find(table_cell_id(0, 7)).bounds();
        let right_header = window.find(("col-header", 7usize)).bounds();
        assert_eq!(right_header.left(), right_cell.left());
        assert!(
            right_cell.right() > px(600.) && right_cell.right() <= px(640.),
            "the right-fixed column is not at the right edge: {right_cell:?}"
        );

        // A right-fixed column is always in view, so scrolling to it keeps
        // the offset.
        table.update(cx, |table, cx| table.scroll_to_col(7, cx));
        assert_eq!(table.read(cx).horizontal_scroll_handle.offset().x, px(0.));

        table.update(cx, |table, cx| table.scroll_to_col(6, cx));
        window.render_frame(cx);
        assert!(table.read(cx).horizontal_scroll_handle.offset().x < px(0.));
        assert_eq!(window.find(table_cell_id(0, 0)).bounds(), left_cell);
        assert_eq!(window.find(table_cell_id(0, 7)).bounds(), right_cell);
        assert_eq!(
            window.find(("col-header", 7usize)).bounds().left(),
            right_cell.left()
        );

        // Ranges count only the six columns between the fixed ones.
        let ranges = table.read(cx).delegate().visible_column_ranges.clone();
        assert!(!ranges.is_empty());
        assert!(
            ranges.iter().all(|range| range.end <= 6),
            "reported a fixed column: {ranges:?}"
        );
        assert_eq!(ranges.last().map(|range| range.end), Some(6));
    })
    .unwrap();
}

/// Reordering columns of differing widths and switching to RTL keeps scrolled
/// body cells aligned with their column headers alongside fixed columns.
#[gpui_kit::test]
fn table_aligns_body_cells_with_headers_after_reorder_and_rtl(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;

    let delegate = TableProbe {
        columns_count: 8,
        left_columns_count: 1,
        right_columns_count: 1,
        ..TableProbe::new(3)
    };
    let (handle, table) = open_table_probe_with_delegate(cx, delegate, false);
    cx.update_window(handle, |_, window, cx| {
        let assert_aligned = |window: &mut Window, cols: &[usize]| {
            for &col_ix in cols {
                let header = window.find(("col-header", col_ix)).bounds();
                let cell = window.find(table_cell_id(0, col_ix)).bounds();
                assert_eq!(cell.left(), header.left(), "col {col_ix} left mismatch");
                assert_eq!(
                    cell.size.width, header.size.width,
                    "col {col_ix} width mismatch"
                );
            }
        };
        let drag = |window: &mut Window,
                    start: gpui_kit::Point<gpui_kit::Pixels>,
                    end: gpui_kit::Point<gpui_kit::Pixels>,
                    cx: &mut App| {
            let mouse_move = |position, pressed_button| gpui_kit::MouseMoveEvent {
                position,
                pressed_button,
                modifiers: Default::default(),
            };
            window.dispatch_event(mouse_move(start, None).to_platform_input(), cx);
            window.render_frame(cx);
            window.dispatch_event(
                gpui_kit::MouseDownEvent {
                    button: gpui_kit::MouseButton::Left,
                    position: start,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            for step in 1..=6 {
                let t = step as f32 / 6.;
                let pos = point(start.x + (end.x - start.x) * t, start.y);
                window.dispatch_event(
                    mouse_move(pos, Some(gpui_kit::MouseButton::Left)).to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
            }
            window.dispatch_event(
                gpui_kit::MouseUpEvent {
                    button: gpui_kit::MouseButton::Left,
                    position: end,
                    modifiers: Default::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        };

        window.render_frame(cx);
        // Resize column 1 narrower so reordering changes `col_origins` offsets.
        let col1 = window.find(("col-header", 1usize)).bounds();
        let handle_start = point(col1.right() - px(1.), col1.center().y);
        drag(
            window,
            handle_start,
            handle_start - point(px(60.), px(0.)),
            cx,
        );
        assert_eq!(table.read(cx).col_width(1), Some(px(120.)));

        // Drag column 1 past column 2's center (staying left of the right-fixed
        // column) to reorder within the scrollable region.
        let col1_center = window.find(("col-header", 1usize)).bounds().center();
        let col2_drop_x = window.find(("col-header", 2usize)).bounds().center().x + px(20.);
        drag(window, col1_center, point(col2_drop_x, col1_center.y), cx);
        assert_eq!(table.read(cx).col_width(2), Some(px(120.)));
        assert_aligned(window, &[0, 1, 2, 7]);

        // Scroll horizontally after reorder and check alignment.
        table.update(cx, |table, cx| table.scroll_to_col(6, cx));
        window.render_frame(cx);
        assert_aligned(window, &[0, 5, 6, 7]);

        // Switch global layout direction to RTL and verify header/cell alignment.
        gpui_kit::base::LayoutDirection::set_global(gpui_kit::base::LayoutDirection::Rtl, cx);
        window.render_frame(cx);
        assert_aligned(window, &[0, 5, 6, 7]);

        table.update(cx, |table, cx| table.scroll_to_col(1, cx));
        window.render_frame(cx);
        assert_aligned(window, &[0, 1, 2, 7]);

        gpui_kit::base::LayoutDirection::set_global(gpui_kit::base::LayoutDirection::Ltr, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_modifier_clicks_select_rows_unless_turned_off(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let secondary = cx.update(|cx| Modifiers::secondary_key(cx));
    let shift = Modifiers::shift();
    // The row header, shown in cell selection, is the narrow column before
    // the cells.
    let row_header = ClickOptions::new().with_offset(point(px(6.), px(5.)));
    for (select_on_modifier_click, expected) in [(true, Some(3)), (false, Some(1))] {
        for cell_selectable in [false, true] {
            let (handle, handle_content) =
                common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
                    cx.new(|cx| Records {
                        table: cx.new(|cx| {
                            TableState::new(Rows, window, cx)
                                .cell_selectable(cell_selectable)
                                .select_on_modifier_click(select_on_modifier_click)
                        }),
                    })
                });
            cx.update_window(handle.into(), |_, window, cx| {
                let table = handle_content.read(cx).table.clone();
                if cell_selectable {
                    window.click_with_options(("row", 1usize), row_header, cx);
                    window.click_with_options(
                        ("row", 3usize),
                        row_header.with_modifiers(secondary),
                        cx,
                    );
                    assert_eq!(table.read(cx).selected_row(), expected, "row header");
                    window.click_with_options(("row", 3usize), row_header, cx);
                } else {
                    window.click(("row", 1usize), cx);
                    window.click_with_modifiers(("row", 3usize), secondary, cx);
                    assert_eq!(table.read(cx).selected_row(), expected);
                    window.click_with_modifiers(("row", 3usize), shift, cx);
                    assert_eq!(table.read(cx).selected_row(), expected);
                    window.click(("row", 3usize), cx);
                }
                assert_eq!(table.read(cx).selected_row(), Some(3));
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn table_modifier_clicks_on_the_selected_cell_escalate_unless_turned_off(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    // Without a row header, the first cell starts at the row's leading edge.
    let first_cell = ClickOptions::new().with_offset(point(px(6.), px(5.)));
    for (select_on_modifier_click, expected) in [
        (true, TableSelection::Row(1)),
        (false, TableSelection::Cell(1, 0)),
    ] {
        let (handle, handle_content) =
            common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
                cx.new(|cx| Records {
                    table: cx.new(|cx| {
                        TableState::new(Rows, window, cx)
                            .cell_selectable(true)
                            .row_header(false)
                            .select_on_modifier_click(select_on_modifier_click)
                    }),
                })
            });
        cx.update_window(handle.into(), |_, window, cx| {
            let table = handle_content.read(cx).table.clone();
            window.click_with_options(("row", 1usize), first_cell, cx);
            assert_eq!(table.read(cx).selection(), TableSelection::Cell(1, 0));
            window.click_with_options(
                ("row", 1usize),
                first_cell.with_modifiers(Modifiers::secondary_key(cx)),
                cx,
            );
            assert_eq!(table.read(cx).selection(), expected);
        })
        .unwrap();
    }
}

struct Choices {
    confirmed: Vec<bool>,
}
impl ListDelegate for Choices {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        2
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        Some(ListItem::new(("choice", ix.row)).child(format!("Choice {}", ix.row)))
    }

    fn set_selected_index(
        &mut self,
        _: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
    }

    fn confirm(&mut self, secondary: bool, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.confirmed.push(secondary);
    }
}
struct Picker {
    list: Entity<ListState<Choices>>,
}
impl Render for Picker {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(List::new(&self.list))
    }
}
#[gpui_kit::test]
fn list_click_confirms_as_secondary_with_the_secondary_modifier(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, picker) = common::open_window(cx, Some(size(px(320.), px(240.))), |window, cx| {
        cx.new(|cx| Picker {
            list: cx.new(|cx| ListState::new(Choices { confirmed: vec![] }, window, cx)),
        })
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("choice", 0usize), cx);
        window.click_with_modifiers(("choice", 1usize), Modifiers::secondary_key(cx), cx);
        let list = picker.read(cx).list.clone();
        assert_eq!(list.read(cx).delegate().confirmed, [false, true]);
    })
    .unwrap();
}

#[derive(Default)]
struct SortableRows {
    sorts: Vec<(usize, ColumnSort)>,
}
impl TableDelegate for SortableRows {
    fn columns_count(&self, _: &App) -> usize {
        2
    }
    fn rows_count(&self, _: &App) -> usize {
        3
    }
    fn column(&self, ix: usize, _: &App) -> Column {
        let column = Column::new(
            format!("column-{ix}"),
            if ix == 0 { "Name" } else { "Status" },
        )
        .width(px(180.));
        if ix == 0 { column.sortable() } else { column }
    }
    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) {
        self.sorts.push((col_ix, sort));
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(format!("{row}:{col}"))
    }
}
struct SortableRecords {
    table: Entity<TableState<SortableRows>>,
}
impl Render for SortableRecords {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(DataTable::new(&self.table))
    }
}

#[gpui_kit::test]
fn table_sort_icon_is_a_labelled_button_that_cycles_the_sort(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, handle_content) =
        common::open_window(cx, Some(size(px(640.), px(320.))), |window, cx| {
            cx.new(|cx| SortableRecords {
                table: cx.new(|cx| TableState::new(SortableRows::default(), window, cx)),
            })
        });
    cx.update_window(handle.into(), |_, window, cx| {
        let table = handle_content.clone().read(cx).table.clone();
        window.render_frame(cx);

        let icon = window.find(("icon-sort", 0usize));
        assert_eq!(icon.role(), Some(gpui_kit::Role::Button));
        assert_eq!(icon.label(), Some("Sort by Name"));
        assert!(window.try_find(("icon-sort", 1usize)).is_none());
        assert_eq!(table.read(cx).selected_col(), None);

        for _ in 0..3 {
            window.click(("icon-sort", 0usize), cx);
        }
        assert_eq!(
            table.read(cx).delegate().sorts,
            vec![
                (0, ColumnSort::Descending),
                (0, ColumnSort::Ascending),
                (0, ColumnSort::Default),
            ]
        );
        // The click also reaches the column header, which selects the column.
        assert_eq!(table.read(cx).selected_col(), Some(0));
    })
    .unwrap();
}

gpui_kit::actions!(collections_test, [Refresh]);

/// Three rows, with an optional menu of the table's own on each row.
struct FewRows {
    row_menu: bool,
}
impl TableDelegate for FewRows {
    fn columns_count(&self, _: &App) -> usize {
        2
    }
    fn rows_count(&self, _: &App) -> usize {
        3
    }
    fn column(&self, ix: usize, _: &App) -> Column {
        Column::new(format!("column-{ix}"), format!("Column {ix}")).width(px(180.))
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(format!("{row}:{col}"))
    }
    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        if self.row_menu {
            menu.menu(format!("Open row {row_ix}"), Box::new(Refresh))
        } else {
            menu
        }
    }
}

/// A table inside a container with a menu of its own.
struct RecordsInMenu {
    table: Entity<TableState<FewRows>>,
}
impl Render for RecordsInMenu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("list")
            .size_full()
            .context_menu(|menu, _, _| menu.menu("Refresh", Box::new(Refresh)))
            .child(DataTable::new(&self.table))
    }
}

fn open_records_in_menu(row_menu: bool, cx: &mut TestAppContext) -> gpui_kit::AnyWindowHandle {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(640.), px(320.))), move |window, cx| {
        cx.new(|cx| RecordsInMenu {
            table: cx.new(|cx| TableState::new(FewRows { row_menu }, window, cx)),
        })
    });
    handle.into()
}

/// Right clicks at `position` and returns the labels of the menu that opens.
fn menu_labels_at(
    handle: gpui_kit::AnyWindowHandle,
    position: impl Fn(&mut Window) -> gpui_kit::Point<gpui_kit::Pixels>,
    cx: &mut TestAppContext,
) -> Vec<String> {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let position = position(window);
        right_click_at(window, position, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let labels = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let labels = ["Refresh", "Open row 0", "Open row 1", "Open row 2"]
                .into_iter()
                .filter(|label| {
                    window.try_find("popup-menu").is_some()
                        && window
                            .within("popup-menu")
                            .try_find_by_label(label)
                            .is_some()
                })
                .map(String::from)
                .collect();
            if window.try_find("popup-menu").is_some() {
                window.within("popup-menu").press("escape", cx);
            }
            labels
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
    labels
}

fn row_point(window: &mut Window) -> gpui_kit::Point<gpui_kit::Pixels> {
    window.find(("row", 1usize)).bounds().origin + point(px(100.), px(5.))
}
fn header_point(window: &mut Window) -> gpui_kit::Point<gpui_kit::Pixels> {
    window.find(("row", 0usize)).bounds().origin + point(px(100.), px(-10.))
}
fn below_rows_point(window: &mut Window) -> gpui_kit::Point<gpui_kit::Pixels> {
    window.find(("row", 2usize)).bounds().bottom_left() + point(px(100.), px(60.))
}

/// A table without a menu of its own must not take the right-click from a
/// menu around it: on a row, on the header, or below the last row.
#[gpui_kit::test]
fn a_table_without_a_menu_leaves_right_clicks_to_the_menu_around_it(cx: &mut TestAppContext) {
    let handle = open_records_in_menu(false, cx);
    assert_eq!(menu_labels_at(handle, row_point, cx), ["Refresh"]);
    assert_eq!(menu_labels_at(handle, header_point, cx), ["Refresh"]);
    assert_eq!(menu_labels_at(handle, below_rows_point, cx), ["Refresh"]);
}

/// A table with a row menu keeps it for rows, and the menu around the table
/// still opens on the header and below the last row, even right after a row
/// was right clicked.
#[gpui_kit::test]
fn a_table_row_menu_wins_on_rows_only(cx: &mut TestAppContext) {
    let handle = open_records_in_menu(true, cx);
    assert_eq!(menu_labels_at(handle, row_point, cx), ["Open row 1"]);
    assert_eq!(menu_labels_at(handle, header_point, cx), ["Refresh"]);
    assert_eq!(menu_labels_at(handle, row_point, cx), ["Open row 1"]);
    assert_eq!(menu_labels_at(handle, below_rows_point, cx), ["Refresh"]);
}

/// A tree without a menu builder leaves right clicks to the menu around it.
struct FilesInMenu {
    tree: Entity<TreeState>,
}
impl Render for FilesInMenu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("files")
            .size_full()
            .context_menu(|menu, _, _| menu.menu("Refresh", Box::new(Refresh)))
            .child(Tree::new(&self.tree, |ix, entry, _, _, _| {
                ListItem::new(("file", ix)).child(entry.item().label.clone())
            }))
    }
}

#[gpui_kit::test]
fn a_tree_without_a_menu_leaves_right_clicks_to_the_menu_around_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, _) = common::open_window(cx, Some(size(px(480.), px(320.))), |_, cx| {
        cx.new(|cx| FilesInMenu {
            tree: cx.new(|cx| {
                TreeState::new(cx).items(vec![
                    TreeItem::new("src", "src"),
                    TreeItem::new("tests", "tests"),
                ])
            }),
        })
    });
    let labels = menu_labels_at(
        handle.into(),
        |window| window.find(0usize).bounds().center(),
        cx,
    );
    assert_eq!(labels, ["Refresh"]);
}
