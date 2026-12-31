use crate::{
    ActiveTheme, Sizable, Size, ThemeStyled as _,
    actions::{
        Cancel, ExtendSelectionDown, ExtendSelectionLeft, ExtendSelectionPageDown,
        ExtendSelectionPageUp, ExtendSelectionRight, ExtendSelectionToFirst, ExtendSelectionToLast,
        ExtendSelectionUp, SelectDown, SelectFirst, SelectLast, SelectNextColumn, SelectPageDown,
        SelectPageUp, SelectPrevColumn, SelectUp,
    },
    input::SelectAll,
    scroll::ScrollbarMode,
    table::{TableDelegate, TableState},
};
use gpui::{
    App, Context, Edges, Entity, Focusable, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder,
};
use gpui_base::{A11yDisabledExt as _, TestSupportExt as _};

const CONTEXT: &'static str = "DataTable";
pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, Some(CONTEXT)),
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("left", SelectPrevColumn, Some(CONTEXT)),
        KeyBinding::new("right", SelectNextColumn, Some(CONTEXT)),
        KeyBinding::new("home", SelectFirst, Some(CONTEXT)),
        KeyBinding::new("end", SelectLast, Some(CONTEXT)),
        KeyBinding::new("pageup", SelectPageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", SelectPageDown, Some(CONTEXT)),
        KeyBinding::new("shift-up", ExtendSelectionUp, Some(CONTEXT)),
        KeyBinding::new("shift-down", ExtendSelectionDown, Some(CONTEXT)),
        KeyBinding::new("shift-left", ExtendSelectionLeft, Some(CONTEXT)),
        KeyBinding::new("shift-right", ExtendSelectionRight, Some(CONTEXT)),
        KeyBinding::new("shift-home", ExtendSelectionToFirst, Some(CONTEXT)),
        KeyBinding::new("shift-end", ExtendSelectionToLast, Some(CONTEXT)),
        KeyBinding::new("shift-pageup", ExtendSelectionPageUp, Some(CONTEXT)),
        KeyBinding::new("shift-pagedown", ExtendSelectionPageDown, Some(CONTEXT)),
        KeyBinding::new(
            if cx.platform_info().is_mac() {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            SelectAll,
            Some(CONTEXT),
        ),
    ]);
}

pub(super) struct TableOptions {
    pub(super) scroll_bounce: Option<bool>,
    pub(super) scrollbar_visible: Edges<bool>,
    pub(super) scrollbar_mode: Option<ScrollbarMode>,
    /// Set stripe style of the table.
    pub(super) stripe: bool,
    /// Set to use border style of the table.
    pub(super) bordered: bool,
    /// Draw the border on the inner edge of the fixed columns.
    pub(super) fixed_cols_border: bool,
    /// The cell size of the table.
    pub(super) size: Size,
    /// Height of each header row. `None` uses [`Size::table_row_height`].
    pub(super) header_row_height: Option<Pixels>,
}

impl Default for TableOptions {
    fn default() -> Self {
        Self {
            scroll_bounce: None,
            scrollbar_visible: Edges::all(true),
            scrollbar_mode: None,
            stripe: false,
            bordered: true,
            fixed_cols_border: true,
            size: Size::default(),
            header_row_height: None,
        }
    }
}

/// A table element with support for row, column, and cell selection.
///
/// # Features
///
/// - **Multiple Selection Modes**: Support for row, column, and cell selection
/// - **Cell Selection**: Click to select individual cells, with keyboard navigation
/// - **Virtual Scrolling**: Efficient rendering of large datasets
/// - **Resizable Columns**: Drag column borders to resize
/// - **Movable Columns**: Drag column headers to reorder
/// - **Fixed Columns**: Pin columns to the left or right side
/// - **Sortable Columns**: Click column headers to sort
/// - **Context Menus**: Right-click support for rows and cells
///
/// # Cell Selection Mode
///
/// When cell selection is enabled via [`TableState::cell_selectable()`]:
/// - Click on cells to select them
/// - A row header column appears on the left for selecting entire rows
///   (use [`TableState::row_header()`] to hide it)
/// - Keyboard navigation (arrow keys, Tab, Home, End, PageUp, PageDown) works at cell level
/// - Right-click and double-click events are supported
///
/// See [`TableState`] for more details on cell selection.
///
/// # Example
///
/// ```rust,ignore
/// let table_state = cx.new(|cx| {
///     TableState::new(delegate, cx)
///         .cell_selectable(true)
///         .row_selectable(true)
/// });
///
/// DataTable::new(&table_state)
///     .stripe(true)
///     .bordered(true)
/// ```
#[derive(IntoElement)]
pub struct DataTable<D: TableDelegate> {
    state: Entity<TableState<D>>,
    options: TableOptions,
    focus_ring_enabled: bool,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
}

impl<D> DataTable<D>
where
    D: TableDelegate,
{
    /// Create a new DataTable element with the given [`TableState`].
    pub fn new(state: &Entity<TableState<D>>) -> Self {
        Self {
            state: state.clone(),
            options: TableOptions::default(),
            focus_ring_enabled: true,
            accessibility_label: None,
            accessibility_id: None,
        }
    }

    /// Sets the label exposed to accessibility clients, the table's name.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set to use stripe style of the table, default to false.
    pub fn stripe(mut self, stripe: bool) -> Self {
        self.options.stripe = stripe;
        self
    }

    /// Bounce the rows at the vertical boundaries, keeping headers and
    /// scrollbars fixed. On by default on iOS,
    /// Android and macOS, off elsewhere.
    pub fn scroll_bounce(mut self, enabled: bool) -> Self {
        self.options.scroll_bounce = Some(enabled);
        self
    }

    /// Set to use border style of the table, default to true.
    pub fn bordered(mut self, bordered: bool) -> Self {
        self.options.bordered = bordered;
        self
    }

    /// Set the height of each header row.
    ///
    /// Column-group rows use the same height, so the whole header is this
    /// height times the number of header rows. Body rows keep the height from
    /// [`Size::table_row_height`]. When this is unset, header rows use that
    /// same height.
    pub fn header_row_height(mut self, height: impl Into<Pixels>) -> Self {
        self.options.header_row_height = Some(height.into());
        self
    }

    /// Set whether to draw the border on the inner edge of the fixed columns,
    /// the right edge of left-fixed columns and the left edge of right-fixed
    /// columns, default to true.
    ///
    /// Turn it off when the fixed cells draw that edge themselves, so the
    /// boundary is not drawn twice.
    pub fn fixed_cols_border(mut self, fixed_cols_border: bool) -> Self {
        self.options.fixed_cols_border = fixed_cols_border;
        self
    }

    /// Set scrollbar visibility.
    pub fn scrollbar_visible(mut self, vertical: bool, horizontal: bool) -> Self {
        self.options.scrollbar_visible = Edges {
            right: vertical,
            bottom: horizontal,
            ..Default::default()
        };
        self
    }

    /// Set the show mode of both the vertical and horizontal scrollbars.
    ///
    /// Defaults to the theme's [`ScrollbarMode`]. A data grid can use
    /// [`ScrollbarMode::Always`] so that the columns out of view are visible
    /// without scrolling.
    pub fn scrollbar_mode(mut self, mode: ScrollbarMode) -> Self {
        self.options.scrollbar_mode = Some(mode);
        self
    }
}

impl<D> Sizable for DataTable<D>
where
    D: TableDelegate,
{
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.options.size = size.into();
        self
    }
}

impl<D> crate::FocusableExt for DataTable<D>
where
    D: TableDelegate,
{
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring_enabled = enabled;
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.focus_ring_enabled
    }
}

/// A key that moves the selection: the scrollbars show if the table follows it.
fn by_key<D: TableDelegate, A>(
    handler: impl Fn(&mut TableState<D>, &A, &mut Window, &mut Context<TableState<D>>),
) -> impl Fn(&mut TableState<D>, &A, &mut Window, &mut Context<TableState<D>>) {
    move |state, action, window, cx| {
        state.scroll_requested = false;
        handler(state, action, window, cx);
        // Without a scroll nothing may be drawn to read the note, which would
        // then claim a later scroll of the application.
        if state.scroll_requested {
            gpui_base::reveal_scrollbar(&state.vertical_scroll_handle, window, cx);
            gpui_base::reveal_scrollbar(&state.horizontal_scroll_handle, window, cx);
        }
    }
}

impl<D> RenderOnce for DataTable<D>
where
    D: TableDelegate,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let bordered = self.options.bordered;
        let focus_ring_enabled = self.focus_ring_enabled;
        let focus_handle = self.state.focus_handle(cx);
        let (role, rows_count, columns_count, multiple) = self.state.update(cx, |state, cx| {
            state.options = self.options;
            // A table that selects rows or cells is a grid.
            let role = if state.row_selectable || state.cell_selectable {
                gpui::Role::Grid
            } else {
                gpui::Role::Table
            };
            let delegate = state.delegate();
            (
                role,
                delegate.rows_count(cx),
                delegate.columns_count(cx),
                state.is_multiple(),
            )
        });

        // The element that holds the keyboard focus is the table's
        // accessibility node: GPUI reports focus only on an element with a
        // role, and otherwise falls back to the window.
        div()
            .id("table")
            .test_support()
            .role(role)
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            // The counts cover every row, not just the rendered ones, plus
            // the header row.
            .aria_row_count(rows_count + 1)
            .aria_column_count(columns_count)
            .size_full()
            .key_context(CONTEXT)
            .on_action(window.listener_for(&self.state, TableState::action_cancel))
            .on_action(window.listener_for(&self.state, by_key(TableState::action_select_next)))
            .on_action(window.listener_for(&self.state, by_key(TableState::action_select_prev)))
            .on_action(window.listener_for(&self.state, by_key(TableState::action_select_next_col)))
            .on_action(window.listener_for(&self.state, by_key(TableState::action_select_prev_col)))
            .on_action(
                window.listener_for(&self.state, by_key(TableState::action_select_first_column)),
            )
            .on_action(
                window.listener_for(&self.state, by_key(TableState::action_select_last_column)),
            )
            .on_action(window.listener_for(&self.state, by_key(TableState::action_select_page_up)))
            .on_action(
                window.listener_for(&self.state, by_key(TableState::action_select_page_down)),
            )
            .on_action(window.listener_for(&self.state, TableState::action_show_context_menu))
            // Registered only for a multiple selection, so these keys keep
            // propagating from a single-selection table.
            .when(multiple, |this| {
                this.on_action(
                    window.listener_for(&self.state, by_key(TableState::action_extend_up)),
                )
                .on_action(window.listener_for(&self.state, by_key(TableState::action_extend_down)))
                .on_action(window.listener_for(&self.state, by_key(TableState::action_extend_left)))
                .on_action(
                    window.listener_for(&self.state, by_key(TableState::action_extend_right)),
                )
                .on_action(
                    window.listener_for(&self.state, by_key(TableState::action_extend_to_first)),
                )
                .on_action(
                    window.listener_for(&self.state, by_key(TableState::action_extend_to_last)),
                )
                .on_action(
                    window.listener_for(&self.state, by_key(TableState::action_extend_page_up)),
                )
                .on_action(
                    window.listener_for(&self.state, by_key(TableState::action_extend_page_down)),
                )
                .on_action(window.listener_for(&self.state, TableState::action_select_all))
                .on_action(window.listener_for(&self.state, TableState::action_copy))
            })
            .bg(cx.theme().tokens.table)
            .when(bordered, |this| {
                this.rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
            })
            .child(self.state)
            // Clicking a row focuses the table too, so only keyboard focus
            // shows it, as CSS `:focus-visible` does.
            .when(
                focus_ring_enabled
                    && focus_handle.is_focused(window)
                    && window.last_input_was_keyboard(),
                |this| this.focus_ring_style(window, cx),
            )
            .track_control_focus(&focus_handle)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Context, Entity, Render, TestAppContext, VisualTestContext, Window, div,
        px,
    };

    use super::*;
    use crate::{
        FocusableExt as _,
        table::{Column, TableState},
    };

    struct RowsDelegate;

    impl TableDelegate for RowsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            1
        }
        fn rows_count(&self, _: &App) -> usize {
            3
        }
        fn column(&self, _: usize, _: &App) -> Column {
            Column::new("name", "Name")
        }
        fn render_td(
            &mut self,
            row: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div().child(row.to_string())
        }
    }

    struct FocusRingHarness {
        state: Entity<TableState<RowsDelegate>>,
        focus_ring: bool,
    }

    impl Render for FocusRingHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(240.))
                .h(px(160.))
                .child(DataTable::new(&self.state).focus_ring(self.focus_ring))
        }
    }

    /// Focuses the table and moves the selection with the keyboard, the way
    /// a user arriving with up/down sees the ring.
    fn keyboard_focused_table(cx: &mut TestAppContext, focus_ring: bool) -> &mut VisualTestContext {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(move |window, cx| FocusRingHarness {
            state: cx.new(|cx| TableState::new(RowsDelegate, window, cx)),
            focus_ring,
        });
        let state = view.read_with(cx, |view, _| view.state.clone());
        cx.update(|window, cx| {
            let handle = state.focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.simulate_keystrokes("down");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx
    }

    struct WideDelegate(std::rc::Rc<std::cell::Cell<usize>>);

    impl TableDelegate for WideDelegate {
        fn columns_count(&self, _: &App) -> usize {
            500
        }
        fn rows_count(&self, _: &App) -> usize {
            10
        }
        fn column(&self, ix: usize, _: &App) -> Column {
            Column::new(format!("c{ix}"), format!("c{ix}")).width(px(120.))
        }
        fn render_th(
            &mut self,
            ix: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            div().child(format!("c{ix}"))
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

    struct WideHarness(Entity<TableState<WideDelegate>>);

    impl Render for WideHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(DataTable::new(&self.0))
        }
    }

    /// Issue #4801: the first frame, before the table knows its bounds, must
    /// not build a header cell for every column.
    #[gpui::test]
    fn first_frame_builds_only_visible_header_columns(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let built = std::rc::Rc::new(std::cell::Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let built = built.clone();
            move |window, cx| {
                WideHarness(cx.new(|cx| TableState::new(WideDelegate(built), window, cx)))
            }
        });
        // The window draws its first frame while it is created.
        let mut first = built.get();
        if first == 0 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            first = built.get();
        }
        let viewport = cx.update(|window, _| window.viewport_size().width);
        let fit = ((viewport + px(200.)) / px(120.)).ceil() as usize + 2;
        assert!(first > 0, "header must render on the first frame");
        assert!(
            first <= fit,
            "first frame built {first} header cells, expected <= {fit}"
        );
    }

    #[gpui::test]
    fn tab_scrolls_a_table_into_view(cx: &mut TestAppContext) {
        use crate::scroll::ScrollableElement as _;
        struct Form(Entity<TableState<RowsDelegate>>);
        impl Render for Form {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::v_flex()
                    .w(px(240.))
                    .h(px(200.))
                    .overflow_y_scrollbar()
                    .child(div().h(px(320.)).flex_none())
                    .child(
                        div()
                            .debug_selector(|| "frame".into())
                            .h(px(160.))
                            .flex_none()
                            .child(DataTable::new(&self.0)),
                    )
                    .child(div().h(px(100.)).flex_none())
            }
        }
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let state = cx.new(|cx| TableState::new(RowsDelegate, window, cx));
            let view = cx.new(|_| Form(state));
            crate::Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        assert_eq!(cx.debug_bounds("frame").unwrap().top(), px(320.));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.debug_bounds("frame").unwrap().bottom(), px(200.));
    }

    #[gpui::test]
    fn test_data_table_builder(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| FocusRingHarness {
            state: cx.new(|cx| TableState::new(RowsDelegate, window, cx)),
            focus_ring: true,
        });
        let state = view.read_with(cx, |view, _| view.state.clone());
        assert!(DataTable::new(&state).is_focus_ring_enabled());

        let table = DataTable::new(&state)
            .stripe(true)
            .bordered(false)
            .scroll_bounce(false)
            .header_row_height(px(32.))
            .fixed_cols_border(false)
            .scrollbar_visible(false, true)
            .scrollbar_mode(ScrollbarMode::Always)
            .with_size(Size::Small)
            .focus_ring(false);
        assert!(table.options.stripe);
        assert!(!table.options.bordered);
        assert_eq!(table.options.scroll_bounce, Some(false));
        assert_eq!(table.options.header_row_height, Some(px(32.)));
        assert!(!table.options.fixed_cols_border);
        assert!(!table.options.scrollbar_visible.right);
        assert!(table.options.scrollbar_visible.bottom);
        assert_eq!(table.options.scrollbar_mode, Some(ScrollbarMode::Always));
        assert_eq!(table.options.size, Size::Small);
        assert!(!table.is_focus_ring_enabled());
        assert!(table.focus_ring(true).is_focus_ring_enabled());
    }

    #[gpui::test]
    fn data_table_draws_the_focus_ring_by_default(cx: &mut TestAppContext) {
        let cx = keyboard_focused_table(cx, true);
        assert!(
            cx.debug_bounds("focus-ring").is_some(),
            "a keyboard-focused table draws its focus ring"
        );
    }

    #[gpui::test]
    fn data_table_focus_ring_can_be_turned_off(cx: &mut TestAppContext) {
        let cx = keyboard_focused_table(cx, false);
        assert!(
            cx.debug_bounds("focus-ring").is_none(),
            "`focus_ring(false)` must not draw a ring"
        );
    }
}
