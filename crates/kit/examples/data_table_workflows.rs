//! Column filters, collapsible groups, and inline editing for application-owned data.

extern crate gpui_kit as gpui;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    table::{Column, DataTable, TableDelegate, TableEvent, TableSelection, TableState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const QUANTITY_COLUMN: usize = 3;

actions!(order_table, [EditQuantity, CancelQuantityEdit]);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Warehouse {
    East,
    Central,
    West,
}

impl Warehouse {
    const ALL: [Self; 3] = [Self::East, Self::Central, Self::West];

    fn name(self) -> &'static str {
        match self {
            Self::East => "East",
            Self::Central => "Central",
            Self::West => "West",
        }
    }
}

struct Order {
    id: u64,
    customer: SharedString,
    warehouse: Warehouse,
    quantity: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VisibleRow {
    Warehouse(Warehouse),
    Order(usize),
}

struct QuantityEdit {
    order_id: u64,
    input: Entity<InputState>,
    rejected: Option<SharedString>,
    _events: Subscription,
}

struct Orders {
    records: Vec<Order>,
    rows: Vec<VisibleRow>,
    customer_filter: String,
    warehouse_filter: String,
    grouped: bool,
    collapsed: [bool; 3],
    group_counts: [usize; 3],
    editing: Option<QuantityEdit>,
}

impl Orders {
    fn new() -> Self {
        let customers = ["Juniper", "Spruce", "Hawthorn", "Cedar", "Alder", "Willow"];
        let mut orders = Self {
            records: (0..600)
                .map(|ix| Order {
                    id: 1000 + ix as u64,
                    customer: customers[ix % customers.len()].into(),
                    warehouse: Warehouse::ALL
                        [(ix / customers.len() + ix / 2) % Warehouse::ALL.len()],
                    quantity: 1 + (ix % 40) as u32,
                })
                .collect(),
            rows: Vec::new(),
            customer_filter: String::new(),
            warehouse_filter: String::new(),
            grouped: false,
            collapsed: [false; 3],
            group_counts: [0; 3],
            editing: None,
        };
        orders.rebuild_rows();
        orders
    }

    fn rebuild_rows(&mut self) {
        let mut groups: [Vec<VisibleRow>; 3] = Default::default();
        self.rows.clear();
        for (ix, order) in self.records.iter().enumerate() {
            if order
                .customer
                .to_ascii_lowercase()
                .contains(&self.customer_filter)
                && order
                    .warehouse
                    .name()
                    .to_ascii_lowercase()
                    .contains(&self.warehouse_filter)
            {
                let row = VisibleRow::Order(ix);
                if self.grouped {
                    groups[order.warehouse as usize].push(row);
                } else {
                    self.rows.push(row);
                }
            }
        }

        if self.grouped {
            for (warehouse, rows) in Warehouse::ALL.into_iter().zip(groups) {
                let ix = warehouse as usize;
                self.group_counts[ix] = rows.len();
                if !rows.is_empty() {
                    self.rows.push(VisibleRow::Warehouse(warehouse));
                    if !self.collapsed[ix] {
                        self.rows.extend(rows);
                    }
                }
            }
        }
    }

    fn update_rows(
        table: &mut TableState<Self>,
        change: impl FnOnce(&mut Self),
        cx: &mut Context<TableState<Self>>,
    ) {
        let selection = table.selection();
        let selected = match selection {
            TableSelection::Row(row) | TableSelection::Cell(row, _) => {
                table.delegate().rows.get(row).copied()
            }
            _ => None,
        };

        let orders = table.delegate_mut();
        change(orders);
        orders.rebuild_rows();
        if let Some(edit) = &orders.editing {
            let visible = orders.rows.iter().any(|row| match *row {
                VisibleRow::Order(ix) => orders.records[ix].id == edit.order_id,
                VisibleRow::Warehouse(_) => false,
            });
            if !visible {
                orders.editing = None;
            }
        }

        if let Some(selected) = selected {
            let next = orders.rows.iter().position(|row| *row == selected);
            match (selection, next) {
                (TableSelection::Row(old), Some(new)) if old != new => {
                    table.set_selected_row(new, cx);
                }
                (TableSelection::Cell(old, col), Some(new)) if old != new => {
                    table.set_selected_cell(new, col, cx);
                }
                (_, None) => table.clear_selection(cx),
                _ => {}
            }
        }

        cx.notify();
    }

    fn set_quantity(&mut self, id: u64, text: &str) -> bool {
        let Ok(quantity) = text.trim().parse::<u32>() else {
            return false;
        };
        let Some(order) = self.records.iter_mut().find(|order| order.id == id) else {
            return false;
        };
        order.quantity = quantity;
        true
    }

    fn begin_edit(
        table: &mut TableState<Self>,
        row: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if col != QUANTITY_COLUMN {
            return;
        }
        let orders = table.delegate_mut();
        let Some(&VisibleRow::Order(ix)) = orders.rows.get(row) else {
            return;
        };
        let order = &orders.records[ix];
        if orders
            .editing
            .as_ref()
            .is_some_and(|editing| editing.order_id == order.id)
        {
            return;
        }

        let value = order.quantity.to_string();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let order_id = order.id;
        let events =
            cx.subscribe_in(
                &input,
                window,
                move |table, input, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        let value = input.read(cx).value();
                        if table.delegate_mut().set_quantity(order_id, &value) {
                            Self::end_edit(table, window, cx);
                        } else if let Some(edit) = &mut table.delegate_mut().editing {
                            edit.rejected = Some(value);
                            cx.notify();
                        }
                    }
                    InputEvent::Blur => {
                        table.delegate_mut().editing = None;
                        cx.notify();
                    }
                    InputEvent::Change => {
                        if let Some(edit) = &mut table.delegate_mut().editing {
                            if edit
                                .rejected
                                .as_ref()
                                .is_some_and(|rejected| rejected != &input.read(cx).value())
                            {
                                edit.rejected = None;
                                cx.notify();
                            }
                        }
                    }
                    InputEvent::Focus => {}
                },
            );

        orders.editing = Some(QuantityEdit {
            order_id,
            input: input.clone(),
            rejected: None,
            _events: events,
        });
        if !table.visible_range().rows().contains(&row) {
            table.scroll_to_row(row, cx);
        }
        table.scroll_to_col(col, cx);
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn end_edit(
        table: &mut TableState<Self>,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        table.delegate_mut().editing = None;
        table.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn text(&self, row: usize, col: usize) -> Option<SharedString> {
        match *self.rows.get(row)? {
            VisibleRow::Warehouse(warehouse) => (col == 0).then(|| {
                format!(
                    "{} ({})",
                    warehouse.name(),
                    self.group_counts[warehouse as usize]
                )
                .into()
            }),
            VisibleRow::Order(ix) => {
                let order = &self.records[ix];
                match col {
                    0 => Some(order.id.to_string().into()),
                    1 => Some(order.customer.clone()),
                    2 => Some(SharedString::from(order.warehouse.name())),
                    QUANTITY_COLUMN => Some(order.quantity.to_string().into()),
                    _ => None,
                }
            }
        }
    }
}

impl TableDelegate for Orders {
    fn columns_count(&self, _: &App) -> usize {
        4
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col: usize, _: &App) -> Column {
        match col {
            0 => Column::new("order", "Order").width(px(180.)),
            1 => Column::new("customer", "Customer").width(px(180.)),
            2 => Column::new("warehouse", "Warehouse").width(px(155.)),
            _ => Column::new("quantity", "Quantity")
                .width(px(112.))
                .text_right(),
        }
    }

    fn render_tr(
        &mut self,
        row: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        match self.rows.get(row).copied() {
            Some(VisibleRow::Order(ix)) => div().id(("order", self.records[ix].id)),
            Some(VisibleRow::Warehouse(w)) => div().id(("warehouse", w as usize)),
            None => div().id(("filler", row)),
        }
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        self.text(row, col)
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        match self.rows[row] {
            VisibleRow::Warehouse(warehouse) if col == 0 => {
                let ix = warehouse as usize;
                let collapsed = self.collapsed[ix];
                let name = warehouse.name();
                let count = self.group_counts[ix];
                let action = if collapsed { "Expand" } else { "Collapse" };
                Button::new(("toggle-warehouse", ix))
                    .ghost()
                    .xsmall()
                    .label(format!(
                        "{} {name} ({count})",
                        if collapsed { "▸" } else { "▾" }
                    ))
                    .accessibility_label(format!("{action} {name}, {count} orders"))
                    .on_click(cx.listener(move |table, _, _, cx| {
                        cx.stop_propagation();
                        Self::update_rows(table, |orders| orders.collapsed[ix] = !collapsed, cx);
                    }))
                    .into_any_element()
            }
            VisibleRow::Order(ix)
                if col == QUANTITY_COLUMN
                    && self
                        .editing
                        .as_ref()
                        .is_some_and(|edit| edit.order_id == self.records[ix].id) =>
            {
                let edit = self.editing.as_ref().unwrap();
                let label = if edit.rejected.is_some() {
                    "Quantity must be a nonnegative whole number"
                } else {
                    "Quantity"
                };
                div()
                    .id("quantity-editor")
                    .key_context("OrderQuantityEditor")
                    .w_full()
                    .on_action(cx.listener(|table, _: &CancelQuantityEdit, window, cx| {
                        Self::end_edit(table, window, cx);
                    }))
                    .when(edit.rejected.is_some(), |this| {
                        this.border_1().border_color(cx.theme().danger)
                    })
                    .child(
                        Input::new(&edit.input)
                            .xsmall()
                            .aria_label(label)
                            .bordered(false),
                    )
                    .into_any_element()
            }
            _ => div().children(self.text(row, col)).into_any_element(),
        }
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        h_flex()
            .size_full()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child("No matching orders. Clear the filters to see all orders.")
    }
}

struct OrderTable {
    customer: Entity<InputState>,
    warehouse: Entity<InputState>,
    table: Entity<TableState<Orders>>,
    _subscriptions: [Subscription; 3],
}

impl OrderTable {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let customer = cx.new(|cx| InputState::new(window, cx).placeholder("Filter customer"));
        let warehouse = cx.new(|cx| InputState::new(window, cx).placeholder("Filter warehouse"));
        let table = cx.new(|cx| TableState::new(Orders::new(), window, cx).cell_selectable(true));

        let customer_events = cx.subscribe(&customer, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                let query = input.read(cx).value().trim().to_ascii_lowercase();
                this.table.update(cx, |table, cx| {
                    Orders::update_rows(table, |orders| orders.customer_filter = query, cx);
                });
            }
        });
        let warehouse_events = cx.subscribe(&warehouse, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                let query = input.read(cx).value().trim().to_ascii_lowercase();
                this.table.update(cx, |table, cx| {
                    Orders::update_rows(table, |orders| orders.warehouse_filter = query, cx);
                });
            }
        });
        let table_events = cx.subscribe_in(&table, window, |_, table, event, window, cx| {
            if let TableEvent::DoubleClickedCell(row, col) = *event {
                table.update(cx, |table, cx| {
                    Orders::begin_edit(table, row, col, window, cx)
                });
            }
        });

        Self {
            customer,
            warehouse,
            table,
            _subscriptions: [customer_events, warehouse_events, table_events],
        }
    }
}

impl Render for OrderTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let orders = self.table.read(cx).delegate();
        let grouped = orders.grouped;
        let has_error = orders
            .editing
            .as_ref()
            .is_some_and(|edit| edit.rejected.is_some());
        v_flex()
            .id("order-table")
            .key_context("OrderTable")
            .on_action(cx.listener(|this, _: &EditQuantity, window, cx| {
                this.table.update(cx, |table, cx| {
                    if let Some((row, col)) = table.selected_cell() {
                        Orders::begin_edit(table, row, col, window, cx);
                    }
                });
            }))
            .size_full()
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().w(px(175.)).child(
                            Input::new(&self.customer)
                                .small()
                                .cleanable(true)
                                .aria_label("Filter customer"),
                        ),
                    )
                    .child(
                        div().w(px(175.)).child(
                            Input::new(&self.warehouse)
                                .small()
                                .cleanable(true)
                                .aria_label("Filter warehouse"),
                        ),
                    )
                    .child(
                        Checkbox::new("group-orders")
                            .label("Group by warehouse")
                            .checked(grouped)
                            .on_click(cx.listener(|this, grouped, _, cx| {
                                this.table.update(cx, |table, cx| {
                                    Orders::update_rows(
                                        table,
                                        |orders| orders.grouped = *grouped,
                                        cx,
                                    );
                                });
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(DataTable::new(&self.table).stripe(true)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(if has_error {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(if has_error {
                        "Enter a nonnegative whole number for Quantity."
                    } else {
                        "Edit Quantity with F2 or double-click. Enter saves. Esc cancels."
                    }),
            )
    }
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f2", EditQuantity, Some("OrderTable > DataTable")),
        KeyBinding::new(
            "escape",
            CancelQuantityEdit,
            Some("OrderQuantityEditor > Input"),
        ),
    ]);
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let bounds = Bounds::centered(None, size(px(800.), px(520.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| OrderTable::new(window, cx)),
            )
            .detach_and_log_err(cx);
        });
}

#[cfg(test)]
mod tests {
    use super::{Orders, VisibleRow, Warehouse};

    #[cfg(feature = "test-support")]
    #[gpui_kit::test]
    fn keyboard_edit_validates_saves_cancels_and_restores_table_focus(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{OrderTable, QUANTITY_COLUMN, bind_keys};
        use gpui_kit::Focusable as _;

        cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| OrderTable::new(window, cx));
        let table = view.read_with(cx, |view, _| view.table.clone());
        cx.update(|window, cx| {
            table.update(cx, |table, cx| {
                table.set_selected_cell(0, QUANTITY_COLUMN, cx);
                table.focus_handle(cx).focus(window, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("f2");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let input = table.read_with(cx, |table, _| {
            table.delegate().editing.as_ref().unwrap().input.clone()
        });
        cx.update(|window, cx| {
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            input.update(cx, |input, cx| input.set_value("-2", window, cx));
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            assert!(
                table
                    .read(cx)
                    .delegate()
                    .editing
                    .as_ref()
                    .unwrap()
                    .rejected
                    .is_some()
            );
            assert_eq!(table.read(cx).delegate().records[0].quantity, 1);
            input.update(cx, |input, cx| input.set_value("42", window, cx));
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(table.read(cx).delegate().records[0].quantity, 42);
            assert!(table.read(cx).delegate().editing.is_none());
            assert!(table.read(cx).focus_handle(cx).is_focused(window));
        });

        cx.simulate_keystrokes("f2");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let input = table
                .read(cx)
                .delegate()
                .editing
                .as_ref()
                .unwrap()
                .input
                .clone();
            input.update(cx, |input, cx| input.set_value("99", window, cx));
        });
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| {
            assert_eq!(table.read(cx).delegate().records[0].quantity, 42);
            assert!(table.read(cx).delegate().editing.is_none());
            assert!(table.read(cx).focus_handle(cx).is_focused(window));
        });
    }

    #[test]
    fn grouping_uses_filtered_rows_and_edits_use_order_identity() {
        let mut orders = Orders::new();
        let order_id = orders.records[4].id;
        orders.grouped = true;
        orders.warehouse_filter = "west".into();
        orders.customer_filter = "alder".into();
        orders.rebuild_rows();

        assert_eq!(
            orders.rows.first(),
            Some(&VisibleRow::Warehouse(Warehouse::West))
        );
        assert_eq!(orders.rows[1], VisibleRow::Order(4));
        assert!(!orders.set_quantity(order_id, "-2"));
        assert!(orders.set_quantity(order_id, "42"));

        orders.collapsed[Warehouse::West as usize] = true;
        orders.rebuild_rows();
        assert_eq!(orders.rows, [VisibleRow::Warehouse(Warehouse::West)]);
        assert_eq!(orders.records[4].quantity, 42);
        assert_eq!(orders.records[0].quantity, 1);
    }
}
