use gpui_base::{
    AutoScroll, GlobalState, SelectionEvents, SelectionModel, SelectionSource, TestSupportExt as _,
    TextSelection,
};
use std::{ops::Range, time::Duration};

use crate::{
    ActiveTheme, ElementExt, Icon, IconName, SelectionKey, StyleSized as _, StyledExt,
    VirtualListScrollHandle,
    actions::{
        Cancel, ExtendSelectionDown, ExtendSelectionLeft, ExtendSelectionPageDown,
        ExtendSelectionPageUp, ExtendSelectionRight, ExtendSelectionToFirst, ExtendSelectionToLast,
        ExtendSelectionUp, SelectDown, SelectFirst, SelectLast, SelectNextColumn, SelectPageDown,
        SelectPageUp, SelectPrevColumn, SelectUp,
    },
    h_flex,
    input::{Copy, SelectAll},
    menu::{ContextMenuExt, KeyboardTrigger, PopupMenu, ShowContextMenu, open_at_position},
    scroll::{ScrollableMask, Scrollbar},
    v_flex,
};
use gpui::{
    AnyElement, AppContext, AvailableSpace, Axis, Bounds, ClickEvent, ClipboardItem, ContentMask,
    Context, Div, DragMoveEvent, Element, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, InteractiveElement, IntoElement, KeyDownEvent, ListSizingBehavior,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    Render, ScrollEvent, ScrollHandle, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled, Task, TextAlign, UniformListScrollHandle, Window,
    WindowId, canvas, div, point, prelude::FluentBuilder, px, size, uniform_list,
};
use rust_i18n::t;
use smallvec::SmallVec;

use super::stripe_fill::StripeFill;
use super::*;

/// How far in from the body's start edge the row menu of [`ShowContextMenu`] opens.
const ROW_MENU_INSET: Pixels = px(32.);

/// Grab room on each side of a resize handle's hairline, so the divider can be
/// caught without pixel-hunting. Both halves of the band are this wide, so
/// widening the grab area stays symmetric about the boundary. `resizable`'s
/// handle pads a hairline the same way, and by the same amount, see
/// `crates/base/src/resizable/resize_handle.rs`.
const HANDLE_PADDING: Pixels = px(4.);

/// A press on a cell, and the drag it becomes.
struct CellDrag {
    /// The pressed cell, where the range starts.
    anchor: (usize, usize),
    position: Point<Pixels>,
    /// Whether the pointer went to another cell. The release is then no click.
    has_moved: bool,
    window_id: WindowId,
    scroll_x: AutoScroll,
    scroll_y: AutoScroll,
}

/// Build a stable `ElementId` for a body cell without heap allocation in the common case.
#[inline]
fn table_cell_id(row_ix: usize, col_ix: usize) -> ElementId {
    match (u32::try_from(row_ix), u32::try_from(col_ix)) {
        (Ok(row), Ok(col)) => {
            ElementId::from(("table-cell", (u64::from(row) << 32) | u64::from(col)))
        }
        _ => format!("table-cell-{}:{}", row_ix, col_ix).into(),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SelectionMode {
    Column,
    Row,
    Cell,
}

impl SelectionMode {
    #[inline(always)]
    fn is_row(&self) -> bool {
        matches!(self, SelectionMode::Row)
    }

    #[inline(always)]
    fn is_column(&self) -> bool {
        matches!(self, SelectionMode::Column)
    }

    #[inline(always)]
    fn is_cell(&self) -> bool {
        matches!(self, SelectionMode::Cell)
    }
}

/// The current selection of a table, as one value.
///
/// Mirrors [`TableEvent::SelectRow`], [`TableEvent::SelectColumn`] and
/// [`TableEvent::SelectCell`]. Match on it instead of combining
/// [`TableState::selected_row`], [`TableState::selected_col`] and
/// [`TableState::selected_cell`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum TableSelection {
    /// Nothing is selected.
    #[default]
    None,
    /// A row is selected.
    Row(usize),
    /// A column is selected.
    Column(usize),
    /// A cell is selected, as `(row_ix, col_ix)`.
    Cell(usize, usize),
}

/// The Table event.
#[derive(Clone)]
pub enum TableEvent {
    /// Single click or move to selected row.
    SelectRow(usize),
    /// Double click on the row.
    DoubleClickedRow(usize),
    /// Selected column.
    SelectColumn(usize),
    /// A cell has been selected (clicked or navigated to via keyboard).
    ///
    /// Emitted when a cell is selected in cell selection mode.
    /// The first `usize` is the row index, and the second `usize` is the column index.
    ///
    /// This event is also emitted when navigating between cells using keyboard shortcuts.
    SelectCell(usize, usize),
    /// A cell has been double-clicked.
    ///
    /// Emitted when a cell is double-clicked in cell selection mode.
    /// The first `usize` is the row index, and the second `usize` is the column index.
    ///
    /// Use this event to trigger actions like opening a detail view or editing the cell content.
    DoubleClickedCell(usize, usize),
    /// The column widths have changed.
    ///
    /// The `Vec<Pixels>` contains the new widths of all columns.
    ColumnWidthsChanged(Vec<Pixels>),
    /// A column has been moved.
    ///
    /// The first `usize` is the original index of the column,
    /// and the second `usize` is the new index of the column.
    MoveColumn(usize, usize),
    /// A row has been right-clicked.
    ///
    /// Contains the row index, or `None` if right-clicked on an empty area.
    /// Use this event to show context menus for rows.
    RightClickedRow(Option<usize>),
    /// A cell has been right-clicked.
    ///
    /// Emitted when a cell is right-clicked in cell selection mode.
    /// The first `usize` is the row index, and the second `usize` is the column index.
    ///
    /// Use this event to show context menus specific to the cell content.
    /// The right-clicked cell is highlighted with a subtle border until another cell is clicked.
    RightClickedCell(usize, usize),
    /// The selection has been cleared.
    ///
    /// This event is emitted when the selection is cleared.
    ClearSelection,
}

/// The visible range of the rows and columns.
#[derive(Debug, Default)]
pub struct TableVisibleRange {
    /// The visible range of the rows.
    rows: Range<usize>,
    /// The visible range of the columns.
    cols: Range<usize>,
}

impl TableVisibleRange {
    /// Returns the visible range of scrollable rows, in table row indices.
    /// Frozen rows occupy a separate leading range.
    pub fn rows(&self) -> &Range<usize> {
        &self.rows
    }

    /// Returns the visible range of the columns.
    pub fn cols(&self) -> &Range<usize> {
        &self.cols
    }
}

/// Where a column resize started: the pointer's x at the press on the
/// resize handle, and the column's width then.
#[derive(Clone)]
struct ResizeOrigin {
    /// Tells whether the column at the dragged index is still the same one.
    key: SharedString,
    x: Pixels,
    width: Pixels,
}

/// Shared horizontal body column virtualization state, computed by the first
/// body row prepainted in a frame and reused by every other row.
#[derive(Clone)]
struct VisibleBodyCols {
    /// Absolute index range of all scrollable columns (`left_fixed..total - right_fixed`).
    scrollable: Range<usize>,
    /// Absolute index range of the currently visible scrollable columns to render.
    visible: Range<usize>,
    /// Horizontal scroll offset (`<= 0`) shared with the header.
    scroll_offset_x: Pixels,
}

/// Lightweight element that lays out and paints one row's precomputed visible
/// scrollable cells directly against the shared horizontal offset.
///
/// Compared to nesting a `VirtualList` in every row, this avoids per-row
/// `ItemSizeLayout` element state, prefix-sum comparisons, binary searches,
/// boxed closures, and `VirtualListScrollHandle` allocations. Compared to
/// placing cells inside a flex container with a dynamic margin, it keeps each
/// row's Taffy subtree to a single leaf node (so `uniform_list::measure_item`
/// builds zero cells) and shifts cells via `prepaint_at` without mutating
/// Taffy styles during horizontal scroll (preserving GPUI Fast's layout cache).
struct TableRowCells<D: TableDelegate> {
    view: Entity<TableState<D>>,
    row_ix: usize,
    scrollable_cols: Range<usize>,
}

impl<D: TableDelegate> Element for TableRowCells<D> {
    type RequestLayoutState = SmallVec<[AnyElement; 32]>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.row_ix.into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let mut style = gpui::Style::default();
        style.size.width = gpui::relative(1.).into();
        style.size.height = gpui::relative(1.).into();
        (window.request_layout(style, None, cx), SmallVec::new())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        items: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Build cell elements inside `view.update`, then release the entity
        // lease before laying out and prepainting cells so nested elements can
        // safely read `TableState` and `gpui-fast` tracks layout outside the
        // entity update scope.
        let mut pending: SmallVec<[(AnyElement, Pixels, Pixels); 32]> = SmallVec::new();
        let scroll_offset_x = self.view.update(cx, |table, cx| {
            let visible_cols = table.visible_body_cols(self.scrollable_cols.clone(), window, cx);
            let base_origin = table
                .col_origins
                .get(visible_cols.scrollable.start)
                .copied()
                .unwrap_or(px(0.));

            for col_ix in visible_cols.visible.clone() {
                let Some(&col_origin) = table.col_origins.get(col_ix) else {
                    continue;
                };
                let Some(col_width) = table.col_groups.get(col_ix).map(|col| col.width) else {
                    continue;
                };

                let cell = table.render_scrollable_cell(self.row_ix, col_ix, window, cx);
                pending.push((cell, col_origin - base_origin, col_width));
            }

            visible_cols.scroll_offset_x
        });

        if pending.is_empty() {
            return;
        }

        let content_mask = ContentMask { bounds };
        window.with_content_mask(Some(content_mask), |window| {
            for (mut cell, rel_origin, col_width) in pending {
                let item_origin = bounds.origin + point(rel_origin + scroll_offset_x, px(0.));
                let available_space = size(
                    AvailableSpace::Definite(col_width),
                    AvailableSpace::Definite(bounds.size.height),
                );

                cell.layout_as_root(available_space, window, cx);
                cell.prepaint_at(item_origin, window, cx);
                items.push(cell);
            }
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        items: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // The enclosing scrollable row container (`overflow_hidden`) already
        // installs the paint content mask.
        for item in items.iter_mut() {
            item.paint(window, cx);
        }
    }
}

/// Compute the visible column range within `0..scrollable_cols.len()` for
/// `scroll_x..(scroll_x + viewport_width)`, matching `VirtualList::visible_range`
/// semantics (binary search on column end offsets with one column of trailing overdraw).
///
/// `col_origins` holds prefix sums of column widths for all columns (`len == total_cols + 1`).
fn visible_scrollable_col_range(
    col_origins: &[Pixels],
    scrollable_cols: Range<usize>,
    scroll_x: Pixels,
    viewport_width: Pixels,
) -> Range<usize> {
    let count = scrollable_cols.len();
    if count == 0 || viewport_width <= px(0.) {
        return 0..0;
    }

    let Some(&base) = col_origins.get(scrollable_cols.start) else {
        return 0..0;
    };
    let Some(rel_ends) = col_origins.get(scrollable_cols.start + 1..=scrollable_cols.end) else {
        return 0..0;
    };

    // Column ends grow monotonically with index, so the first column ending
    // past `edge` is a partition point over the scrollable column ends.
    let ends_before = |edge: Pixels| rel_ends.partition_point(|&end| end <= base + edge);

    let first = ends_before(scroll_x);
    let past_end = ends_before(scroll_x + viewport_width);
    let last = if past_end == count {
        count
    } else {
        (past_end + 2).min(count)
    };
    first..last.max(first)
}

/// The rows of a table, in display order, as rows of a [`SelectionModel`].
struct TableRows<'a, D> {
    delegate: &'a D,
    count: usize,
    cx: &'a App,
}

impl<'a, D: TableDelegate> TableRows<'a, D> {
    fn new(delegate: &'a D, cx: &'a App) -> Self {
        Self {
            delegate,
            count: delegate.rows_count(cx),
            cx,
        }
    }
}

impl<D: TableDelegate> SelectionSource for TableRows<'_, D> {
    fn row_count(&self) -> usize {
        self.count
    }

    fn row_key(&self, row: usize) -> Option<SelectionKey> {
        self.delegate.row_key(row, self.cx)
    }
}

#[derive(Clone)]
pub(crate) struct HeaderCell {
    pub label: SharedString,
    pub width: Pixels,
    col_span: usize,
    is_leaf: bool,
    leaf_col_ix: Option<usize>,
    start_leaf_col_ix: usize,
}

/// The state for [`DataTable`].
///
/// # Selection Modes
///
/// The table supports three selection modes:
/// - **Row Selection**: Select entire rows (default mode)
/// - **Column Selection**: Select entire columns
/// - **Cell Selection**: Select individual cells
///
/// ## Cell Selection
///
/// When `cell_selectable` is enabled, users can:
/// - Click on cells to select them
/// - Right-click on cells to mark them for context menus
/// - Double-click on cells to trigger actions
/// - Navigate between cells using keyboard (arrow keys, Home, End, PageUp, PageDown, Tab)
///
/// When in cell selection mode, a row header column appears on the left side,
/// allowing users to select entire rows by clicking on it.
///
/// # Events
///
/// The table emits the following events related to cell selection:
/// - [`TableEvent::SelectCell`]: Emitted when a cell is selected
/// - [`TableEvent::DoubleClickedCell`]: Emitted when a cell is double-clicked
/// - [`TableEvent::RightClickedCell`]: Emitted when a cell is right-clicked
///
/// # Example
///
/// ```rust,ignore
/// let table_state = cx.new(|cx| {
///     TableState::new(delegate, window, cx)
///         .cell_selectable(true)
///         .row_selectable(true)
/// });
///
/// // Subscribe to cell events
/// cx.subscribe(&table_state, |this, table, event, cx| {
///     match event {
///         TableEvent::SelectCell(row_ix, col_ix) => {
///             println!("Selected cell: ({}, {})", row_ix, col_ix);
///         }
///         TableEvent::DoubleClickedCell(row_ix, col_ix) => {
///             println!("Double-clicked cell: ({}, {})", row_ix, col_ix);
///         }
///         _ => {}
///     }
/// });
/// ```
pub struct TableState<D: TableDelegate> {
    focus_handle: FocusHandle,
    delegate: D,
    pub(super) options: TableOptions,
    /// The bounds of the table container.
    bounds: Bounds<Pixels>,
    /// The bounds of the left fixed head cols.
    fixed_head_cols_bounds: Bounds<Pixels>,
    /// The bounds of the right fixed head cols.
    fixed_right_head_cols_bounds: Bounds<Pixels>,

    col_groups: Vec<ColGroup>,
    /// Prefix sums of `col_groups` widths (`len == col_groups.len() + 1`, starting at `0px`).
    col_origins: Vec<Pixels>,
    header_layout: Vec<Vec<HeaderCell>>,

    /// Whether the table can loop selection, default is true.
    ///
    /// When the prev/next selection is out of the table bounds, the selection will loop to the other side.
    pub loop_selection: bool,
    /// Whether the table can select column.
    pub col_selectable: bool,
    /// Whether the table can select row.
    pub row_selectable: bool,
    /// Whether a row click with the secondary modifier (⌘ on macOS, Ctrl
    /// elsewhere) or Shift held selects the row, default is `true`.
    ///
    /// Set to `false` when the delegate keeps its own multi-row selection and
    /// handles those clicks itself. The table then leaves its selected row
    /// alone on a modified click, so a click that takes a row out of the
    /// delegate's selection is not undone by the table selecting it.
    ///
    /// In cell selection without a row header, a modified click on the
    /// selected cell does not escalate it to its row either.
    select_on_modifier_click: bool,
    /// Whether the table can select cell, default is false.
    ///
    /// When enabled:
    /// - Users can click on individual cells to select them
    /// - A row header column appears on the left for selecting entire rows
    ///   (can be hidden via [`Self::row_header`])
    /// - Keyboard navigation works at the cell level (arrow keys move between cells)
    /// - Right-click and double-click events are supported for cells
    pub cell_selectable: bool,
    /// Whether the row header column is visible when `cell_selectable` is enabled,
    /// default is `true`.
    ///
    /// Set to `false` to hide the narrow leftmost header column while keeping cell
    /// selection — useful when you want to put your own content (e.g. a row index
    /// column) on the left. When hidden, clicking the already-selected cell again
    /// escalates the selection to the whole row so users can still pick rows; row
    /// escalation requires `row_selectable` to be enabled.
    pub row_header: bool,
    /// Whether the table can sort.
    pub sortable: bool,
    /// Active sort keys in priority order. `None` uses single-column sorting.
    sort_columns: Option<Vec<(SharedString, ColumnSort)>>,
    /// Whether the table can resize columns.
    pub col_resizable: bool,
    /// Whether the table can move columns.
    pub col_movable: bool,
    /// Enable/disable fixed columns feature.
    pub col_fixed: bool,

    frozen_rows: usize,
    pending_scroll_to_row: Option<(usize, ScrollStrategy)>,
    /// Scroll handle for the unfrozen rows. Its item indices are relative to
    /// the scrollable band. Use [`Self::scroll_to_row`] for table row indices.
    pub vertical_scroll_handle: UniformListScrollHandle,
    pub horizontal_scroll_handle: VirtualListScrollHandle,

    /// The selected row, or with [`Self::multiple`] the lead row the
    /// keyboard moves from, selected or not.
    selected_row: Option<usize>,
    /// The key of `selected_row` in single selection, to find the row again after the rows change.
    selected_row_key: Option<SelectionKey>,
    /// The selected rows; used only with [`Self::multiple`].
    selection: SelectionModel,
    /// The row count `selection` last saw, to tell it when rows change.
    selection_rows_count: usize,
    selection_events: Entity<SelectionEvents>,
    selection_mode: SelectionMode,
    right_clicked_row: Option<usize>,
    /// Where the row menu was painted last frame, for [`ShowContextMenu`] to open it at a row.
    row_menu: KeyboardTrigger,
    /// The row [`ShowContextMenu`] asked for; `right_clicked_row` would leave its highlight behind a keyboard menu.
    row_menu_row: Option<usize>,
    right_clicked_cell: Option<(usize, usize)>,
    selected_col: Option<usize>,
    /// The selected cell; with [`Self::multiple`] the lead of the range.
    selected_cell: Option<(usize, usize)>,
    /// The cell opposite `selected_cell` in the range, where the range started.
    cell_anchor: Option<(usize, usize)>,
    /// The press on a cell that selects a range when it is dragged.
    cell_drag: Option<CellDrag>,

    /// The column index that is being resized.
    resizing_col: Option<usize>,
    /// Where the press on a resize handle was, and the column's width then.
    resize_origin: Option<ResizeOrigin>,
    /// The column a double-click on its resize handle just fitted.
    ///
    /// The double-click's second press also starts a drag on the handle, which
    /// would move the fitted edge back under the pointer, so resize drags on
    /// this column are ignored until the next single press.
    fitted_col: Option<usize>,

    /// The insertion gap index (`0..=cols_count`) while dragging a column
    /// header: the dragged column will be inserted between the columns
    /// `gap - 1` and `gap` on drop.
    col_drag_gap: Option<usize>,

    /// The visible range of the rows and columns.
    visible_range: TableVisibleRange,
    /// Relative scrollable column index queued by [`Self::scroll_to_col`] before
    /// the first layout when the horizontal viewport width is still unknown.
    pending_scroll_to_col: Option<usize>,
    /// Set when a scroll to a row or a column was asked for, which tells a key
    /// whether the table may scroll for it.
    pub(super) scroll_requested: bool,
    /// Visible body columns for the frame being prepainted. Cleared each time
    /// the scrollable list renders or, with frozen rows, when the header
    /// prepaints. The first prepainted body row then fills it.
    visible_body_cols: Option<VisibleBodyCols>,
    /// The width of the scrollable columns' viewport that `fill` columns were
    /// last fitted to.
    fill_viewport_width: Pixels,

    _measure: Vec<Duration>,
    _load_more_task: Task<()>,
}

impl<D> TableState<D>
where
    D: TableDelegate,
{
    /// Create a new TableState with the given delegate.
    pub fn new(delegate: D, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            options: TableOptions::default(),
            delegate,
            col_groups: Vec::new(),
            col_origins: vec![px(0.)],
            header_layout: Vec::new(),
            horizontal_scroll_handle: VirtualListScrollHandle::new(),
            frozen_rows: 0,
            pending_scroll_to_row: None,
            vertical_scroll_handle: UniformListScrollHandle::new(),
            selection_mode: SelectionMode::Row,
            selected_row: None,
            selected_row_key: None,
            selection: SelectionModel::new(),
            selection_rows_count: 0,
            selection_events: cx.new(|_| SelectionEvents::new()),
            right_clicked_row: None,
            row_menu: KeyboardTrigger::default(),
            row_menu_row: None,
            right_clicked_cell: None,
            selected_col: None,
            selected_cell: None,
            cell_anchor: None,
            cell_drag: None,
            resizing_col: None,
            resize_origin: None,
            fitted_col: None,
            col_drag_gap: None,
            bounds: Bounds::default(),
            fixed_head_cols_bounds: Bounds::default(),
            fixed_right_head_cols_bounds: Bounds::default(),
            visible_range: TableVisibleRange::default(),
            pending_scroll_to_col: None,
            scroll_requested: false,
            visible_body_cols: None,
            fill_viewport_width: px(0.),
            loop_selection: true,
            col_selectable: true,
            row_selectable: true,
            select_on_modifier_click: true,
            cell_selectable: false,
            row_header: true,
            sortable: true,
            sort_columns: None,
            col_movable: true,
            col_resizable: true,
            col_fixed: true,
            _load_more_task: Task::ready(()),
            _measure: Vec::new(),
        };

        this.prepare_col_groups(cx);
        this
    }

    /// Returns the entity that emits [`SelectionChange`] when the multiple
    /// selection changes; read it with [`Self::selected_rows`] and
    /// [`Self::selected_cells`].
    ///
    /// [`SelectionChange`]: gpui_base::SelectionChange
    pub fn selection_events(&self) -> &Entity<SelectionEvents> {
        &self.selection_events
    }

    /// Returns a reference to the delegate.
    pub fn delegate(&self) -> &D {
        &self.delegate
    }

    /// Returns a mutable reference to the delegate.
    pub fn delegate_mut(&mut self) -> &mut D {
        &mut self.delegate
    }

    /// Set to loop selection, default to true.
    pub fn loop_selection(mut self, loop_selection: bool) -> Self {
        self.loop_selection = loop_selection;
        self
    }

    /// Set to enable/disable column movable, default to true.
    pub fn col_movable(mut self, col_movable: bool) -> Self {
        self.col_movable = col_movable;
        self
    }

    /// Set to enable/disable column resizable, default to true.
    pub fn col_resizable(mut self, col_resizable: bool) -> Self {
        self.col_resizable = col_resizable;
        self
    }

    /// Set to enable/disable column sortable, default true
    pub fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }

    /// Enable multi-column sorting. Shift-click a sort control to add,
    /// change or remove a secondary sort without clearing other columns.
    ///
    /// A plain click replaces the ordering. Initially sorted columns are
    /// ordered left to right. Implement [`TableDelegate::perform_multi_sort`]
    /// to apply the resulting order. Single-column sorting is the default.
    pub fn multi_sort(mut self, enabled: bool) -> Self {
        self.sort_columns = enabled.then(|| {
            self.col_groups
                .iter()
                .filter_map(|group| {
                    let sort = group.column.sort?;
                    (sort != ColumnSort::Default).then(|| (group.column.key.clone(), sort))
                })
                .collect()
        });
        self
    }

    /// Set to enable/disable row selectable, default true
    pub fn row_selectable(mut self, row_selectable: bool) -> Self {
        self.row_selectable = row_selectable;
        self
    }

    /// Allows more than one selected row, and with [`Self::cell_selectable`] a
    /// range of cells, default is `false`. Columns stay single-selection.
    ///
    /// A secondary-click (⌘ on macOS, Ctrl elsewhere) adds or removes a row,
    /// Shift-click and Shift with the arrow, Home, End and Page keys select a
    /// range, ⌘A / Ctrl+A selects every row, and Escape clears the
    /// selection. [`Self::select_on_modifier_click`] is ignored.
    ///
    /// While a cell is selected, the same Shift keys, the arrow keys to the
    /// sides, and ⌘A / Ctrl+A select cells, and a drag selects the cells it
    /// covers; see [`Self::selected_cells`].
    ///
    /// Implement [`TableDelegate::row_key`] to keep the selection on its rows
    /// when they are sorted or filtered.
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.selection.set_multiple(multiple);
        self
    }

    pub(super) fn is_multiple(&self) -> bool {
        self.selection.is_multiple()
    }

    /// The selected rows in display order.
    ///
    /// O(rows) with [`TableDelegate::row_key`] or after selecting all; use
    /// [`Self::selected_row_count`] or [`Self::is_row_selected`] when a count
    /// or a membership test is enough.
    pub fn selected_rows(&self, cx: &App) -> Vec<usize> {
        if !self.is_multiple() {
            return self.selected_row().into_iter().collect();
        }
        if !self.selection_mode.is_row() {
            return Vec::new();
        }
        self.selection
            .selected_rows(&TableRows::new(&self.delegate, cx))
    }

    /// Replaces the selected rows; the first becomes the anchor of the next
    /// Shift range and the last the lead. Without [`Self::multiple`] only
    /// the last row is selected.
    ///
    /// Like [`Self::set_selected_row`], this does not scroll.
    pub fn set_selected_rows(
        &mut self,
        rows: impl IntoIterator<Item = usize>,
        cx: &mut Context<Self>,
    ) {
        let rows_count = self.delegate.rows_count(cx);
        let rows = rows.into_iter().filter(|row_ix| *row_ix < rows_count);
        if !self.is_multiple() {
            match rows.last() {
                Some(row_ix) => self.set_selected_row(row_ix, cx),
                None => self.clear_selection(cx),
            }
            return;
        }
        let had_cells = self.selected_cell().is_some();
        let changed = self.update_selection(cx, |selection, table_rows| {
            selection.select_rows(rows, table_rows)
        });
        let mode_changed = !self.selection_mode.is_row();
        self.selection_mode = SelectionMode::Row;
        self.sync_lead(cx);
        if let Some(row_ix) = self.selected_row() {
            cx.emit(TableEvent::SelectRow(row_ix));
        }
        self.selection_changed(changed || had_cells, mode_changed, cx);
    }

    /// Whether the row at `row_ix` is selected, in O(1).
    ///
    /// Use it to target a context menu: when the right-clicked row is
    /// selected, act on every selected row; otherwise on that row alone.
    pub fn is_row_selected(&self, row_ix: usize, cx: &App) -> bool {
        if !self.is_multiple() {
            return self.selected_row() == Some(row_ix);
        }
        self.selection_mode.is_row()
            && self
                .selection
                .is_row_selected(row_ix, || self.delegate.row_key(row_ix, cx))
    }

    /// The number of selected rows, always `selected_rows(cx).len()`.
    ///
    /// O(1), also after selecting all. With [`TableDelegate::row_key`], the
    /// first call after [`Self::refresh`] reads every row key once. Rows
    /// filtered out are not counted, though they stay selected.
    pub fn selected_row_count(&self, cx: &App) -> usize {
        if !self.is_multiple() {
            return usize::from(self.selected_row().is_some());
        }
        if self.selection_mode.is_row() {
            self.selection
                .selected_count(&TableRows::new(&self.delegate, cx))
        } else {
            0
        }
    }

    /// Runs `change` on the multiple selection with the current rows,
    /// telling the selection first when the rows changed. Returns whether
    /// the selection, anchor or lead changed.
    fn update_selection(
        &mut self,
        cx: &App,
        change: impl FnOnce(&mut SelectionModel, &TableRows<'_, D>) -> bool,
    ) -> bool {
        let rows = TableRows::new(&self.delegate, cx);
        let mut changed = false;
        if rows.count != self.selection_rows_count {
            self.selection_rows_count = rows.count;
            changed |= self.selection.invalidate_rows(rows.count);
        }
        if rows.count > 0 {
            let keyed = self.delegate.row_key(0, cx).is_some();
            if keyed != self.selection.is_keyed() {
                changed |= self.selection.set_keyed(keyed, &rows);
            }
        }
        changed | change(&mut self.selection, &rows)
    }

    /// Takes the lead row from the multiple selection, finding it again by
    /// key after the rows changed.
    fn sync_lead(&mut self, cx: &App) {
        self.selected_row = self.selection.lead_row(&TableRows::new(&self.delegate, cx));
    }

    /// Tells the multiple selection that the rows were sorted, filtered,
    /// added or removed.
    fn rows_changed(&mut self, cx: &mut Context<Self>) {
        if !self.is_multiple() {
            self.follow_selected_row_key(cx);
            return;
        }
        let rows_count = self.delegate.rows_count(cx);
        self.selection_rows_count = rows_count;
        let cells_changed = self.limit_cells(rows_count);
        let changed = self.selection.invalidate_rows(rows_count);
        self.sync_lead(cx);
        if changed || cells_changed {
            self.selection_events
                .update(cx, SelectionEvents::emit_change);
        }
    }

    /// Takes the rows and columns that are gone out of the range of cells, and
    /// clears it when none is left. The last column is one that can be selected.
    /// Returns whether the range changed.
    fn limit_cells(&mut self, rows_count: usize) -> bool {
        let Some((rows, cols)) = self.selected_cells() else {
            return false;
        };
        let cols_count = self.col_groups.len();
        if rows.end <= rows_count && cols.end <= cols_count {
            return false;
        }
        let last_col = if cols.end > cols_count {
            (cols.start..cols_count)
                .rev()
                .find(|ix| self.is_col_selectable(*ix))
        } else {
            Some(cols.end - 1)
        };
        let Some(last_col) = last_col.filter(|_| rows.start < rows_count) else {
            self.selected_cell = None;
            self.cell_anchor = None;
            return true;
        };
        for (row_ix, col_ix) in [&mut self.selected_cell, &mut self.cell_anchor]
            .into_iter()
            .flatten()
        {
            *row_ix = (*row_ix).min(rows_count - 1);
            *col_ix = (*col_ix).min(last_col);
        }
        true
    }

    /// Silent on purpose: the user's selection did not change; a row that is gone stays hidden until its key returns.
    fn follow_selected_row_key(&mut self, cx: &App) {
        let Some(key) = self
            .selected_row_key
            .as_ref()
            .filter(|_| self.selection_mode.is_row())
        else {
            return;
        };
        let rows = TableRows::new(&self.delegate, cx);
        let at = |row: usize| rows.row_key(row).as_ref() == Some(key);
        self.selected_row = self
            .selected_row
            .filter(|&row| row < rows.count && at(row))
            .or_else(|| (0..rows.count).find(|&row| at(row)));
    }

    fn selection_changed(&mut self, changed: bool, repaint: bool, cx: &mut Context<Self>) {
        if changed {
            self.selection_events
                .update(cx, SelectionEvents::emit_change);
        }
        if changed || repaint {
            cx.notify();
        } else {
            // Nothing is drawn, so no key scrolls the table.
            self.scroll_requested = false;
        }
    }

    /// Changes the multiple selection and moves the lead to `row_ix`, as a
    /// click or a key does.
    fn change_selection(
        &mut self,
        row_ix: usize,
        scroll: bool,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut SelectionModel, &TableRows<'_, D>) -> bool,
    ) {
        let is_down = self.selected_row.is_none_or(|lead| row_ix > lead);
        let changed = self.update_selection(cx, change);
        let mode_changed = !self.selection_mode.is_row();
        self.selection_mode = SelectionMode::Row;
        self.selected_row = Some(row_ix);
        let right_clicked = self.right_clicked_row.take().is_some();
        if scroll {
            self.scroll_body_to_row(
                row_ix,
                if is_down {
                    ScrollStrategy::Bottom
                } else {
                    ScrollStrategy::Top
                },
                cx,
            );
        }
        cx.emit(TableEvent::SelectRow(row_ix));
        cx.emit(TableEvent::RightClickedRow(None));
        self.selection_changed(changed, mode_changed || right_clicked, cx);
    }

    /// Tells listeners that a multiple selection is gone, as selecting a column does.
    fn clear_multiple(&mut self, cx: &mut Context<Self>) {
        let had_cells = self.is_multiple() && self.selected_cell().is_some();
        if self.clear_rows(cx) || had_cells {
            self.selection_events
                .update(cx, SelectionEvents::emit_change);
        }
    }

    /// Empties a multiple row selection. Returns whether there was one.
    fn clear_rows(&mut self, cx: &App) -> bool {
        self.is_multiple() && self.selection.clear(&TableRows::new(&self.delegate, cx))
    }

    /// A click on a row or its header cell.
    fn click_row(&mut self, e: &ClickEvent, row_ix: usize, cx: &mut Context<Self>) {
        if !self.is_multiple() {
            if self.selects_row_on_click(e, cx) {
                self.select_row(row_ix, true, cx);
            }
            return;
        }
        let modifiers = e.modifiers();
        let secondary = modifiers.secondary(cx);
        self.change_selection(row_ix, true, cx, |selection, rows| {
            if modifiers.shift {
                selection.extend_to(row_ix, secondary, rows)
            } else if secondary {
                selection.toggle(row_ix, rows)
            } else {
                selection.select_only(row_ix, rows)
            }
        });
    }

    /// Moves the lead of a multiple selection to the row `target` picks from the
    /// lead and the row count, selecting the range from the anchor: of cells
    /// while a cell is selected, and of rows otherwise.
    fn extend_selection(
        &mut self,
        cx: &mut Context<Self>,
        target: impl FnOnce(&Self, usize, usize, &App) -> usize,
    ) {
        let rows_count = self.delegate.rows_count(cx);
        if rows_count == 0 {
            return;
        }
        if let Some((row_ix, col_ix)) = self.selected_cell() {
            let row_ix = target(self, row_ix.min(rows_count - 1), rows_count, cx);
            self.extend_cells(row_ix, col_ix, cx);
            return;
        }
        if !self.row_selectable || !self.selection_mode.is_row() {
            return;
        }
        self.sync_lead(cx);
        let row_ix = match self.selected_row {
            Some(lead) => target(self, lead.min(rows_count - 1), rows_count, cx),
            None => 0,
        };
        self.change_selection(row_ix, true, cx, |selection, rows| {
            selection.extend_to(row_ix, false, rows)
        });
    }

    pub(super) fn action_extend_up(
        &mut self,
        _: &ExtendSelectionUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(cx, |_, lead, _, _| lead.saturating_sub(1));
    }

    pub(super) fn action_extend_down(
        &mut self,
        _: &ExtendSelectionDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(cx, |_, lead, rows_count, _| (lead + 1).min(rows_count - 1));
    }

    pub(super) fn action_extend_left(
        &mut self,
        _: &ExtendSelectionLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((row_ix, col_ix)) = self.selected_cell() {
            let col_ix = self.nearest_selectable_col(col_ix, false).unwrap_or(col_ix);
            self.extend_cells(row_ix, col_ix, cx);
        } else {
            // Rows do not extend to the side.
            cx.propagate();
        }
    }

    pub(super) fn action_extend_right(
        &mut self,
        _: &ExtendSelectionRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((row_ix, col_ix)) = self.selected_cell() {
            let col_ix = self.nearest_selectable_col(col_ix, true).unwrap_or(col_ix);
            self.extend_cells(row_ix, col_ix, cx);
        } else {
            // Rows do not extend to the side.
            cx.propagate();
        }
    }

    pub(super) fn action_extend_to_first(
        &mut self,
        _: &ExtendSelectionToFirst,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // As Home does, to the first column of a cell and to the first row.
        if let Some((row_ix, _)) = self.selected_cell() {
            if let Some(col_ix) = self.first_selectable_col() {
                self.extend_cells(row_ix, col_ix, cx);
            }
            return;
        }
        self.extend_selection(cx, |_, _, _, _| 0);
    }

    pub(super) fn action_extend_to_last(
        &mut self,
        _: &ExtendSelectionToLast,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((row_ix, _)) = self.selected_cell() {
            if let Some(col_ix) = self.last_selectable_col() {
                self.extend_cells(row_ix, col_ix, cx);
            }
            return;
        }
        self.extend_selection(cx, |_, _, rows_count, _| rows_count - 1);
    }

    pub(super) fn action_extend_page_up(
        &mut self,
        _: &ExtendSelectionPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(cx, |this, lead, _, cx| {
            lead.saturating_sub(this.page_item_count(cx))
        });
    }

    pub(super) fn action_extend_page_down(
        &mut self,
        _: &ExtendSelectionPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(cx, |this, lead, rows_count, cx| {
            (lead + this.page_item_count(cx)).min(rows_count - 1)
        });
    }

    pub(super) fn action_select_all(
        &mut self,
        _: &SelectAll,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_cell().is_some() {
            let last_row = self.delegate.rows_count(cx).checked_sub(1);
            if let (Some(row_ix), Some(first), Some(last)) = (
                last_row,
                self.first_selectable_col(),
                self.last_selectable_col(),
            ) {
                self.change_cells((0, first), (row_ix, last), cx);
            }
            return;
        }
        if !self.row_selectable {
            cx.propagate();
            return;
        }
        let changed = self.update_selection(cx, |selection, rows| selection.select_all(rows));
        let mode_changed = !self.selection_mode.is_row();
        self.selection_mode = SelectionMode::Row;
        self.selection_changed(changed, mode_changed, cx);
    }

    /// Copies the selected cells, unless text in the window is selected or the
    /// delegate gives no text for them.
    pub(super) fn action_copy(&mut self, _: &Copy, window: &mut Window, cx: &mut Context<Self>) {
        let text = (self.cell_selectable
            && self.focus_handle.is_focused(window)
            && !gpui_base::TextSelection::has_selection(window, cx))
        .then(|| self.selected_cells_text(cx))
        .flatten();
        match text {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => cx.propagate(),
        }
    }

    /// The selected cells as spreadsheets exchange them: a line for each row,
    /// with a tab between the columns. `None` when all of them are empty.
    fn selected_cells_text(&self, cx: &App) -> Option<String> {
        let (rows, cols) = self.selected_cells()?;
        let rows = rows.start..rows.end.min(self.delegate.rows_count(cx));
        let cols: Vec<usize> = cols.filter(|ix| self.is_col_selectable(*ix)).collect();

        let mut text = String::new();
        let mut is_empty = true;
        for row_ix in rows.clone() {
            if row_ix > rows.start {
                text.push('\n');
            }
            for (ix, col_ix) in cols.iter().enumerate() {
                if ix > 0 {
                    text.push('\t');
                }
                let cell = self.delegate.cell_text(row_ix, *col_ix, cx);
                is_empty &= cell.is_empty();
                if cell.contains(['\t', '\n', '\r']) || cell.starts_with('"') {
                    // Quoted, or else a spreadsheet splits the cell.
                    text.push('"');
                    text.push_str(&cell.replace('"', "\"\""));
                    text.push('"');
                } else {
                    text.push_str(&cell);
                }
            }
        }
        (!is_empty).then_some(text)
    }

    /// Set whether a row click with the secondary modifier or Shift held
    /// selects the row, default is `true`.
    pub fn select_on_modifier_click(mut self, select_on_modifier_click: bool) -> Self {
        self.select_on_modifier_click = select_on_modifier_click;
        self
    }

    /// Set to enable/disable column selectable, default true
    pub fn col_selectable(mut self, col_selectable: bool) -> Self {
        self.col_selectable = col_selectable;
        self
    }

    /// Set to enable/disable cell selection, default is false.
    ///
    /// When enabled:
    /// - Individual cells become selectable by clicking
    /// - A row header column appears on the left side (can be hidden via [`Self::row_header`])
    /// - Keyboard navigation operates at the cell level
    /// - Cell-specific events (SelectCell, DoubleClickedCell, RightClickedCell) are emitted
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let table_state = cx.new(|cx| {
    ///     TableState::new(delegate, window, cx)
    ///         .cell_selectable(true)  // Enable cell selection
    ///         .row_selectable(true)   // Also allow row selection via row header
    /// });
    /// ```
    pub fn cell_selectable(mut self, cell_selectable: bool) -> Self {
        self.cell_selectable = cell_selectable;
        self
    }

    /// Set whether the row header column is shown, default is `true`.
    ///
    /// Only effective when `cell_selectable` is `true` — otherwise the row header
    /// column is never rendered. Hide it when you want to use the leftmost column
    /// for your own content (e.g. a row index column).
    ///
    /// When hidden, the first click on a cell selects the cell; clicking the
    /// already-selected cell again escalates to selecting the whole row, so users
    /// can still pick rows without the dedicated header column. The row escalation
    /// requires `row_selectable` to be enabled.
    pub fn row_header(mut self, row_header: bool) -> Self {
        self.row_header = row_header;
        self
    }

    /// Keep up to `count` leading data rows below the header while scrolling.
    ///
    /// As the viewport shrinks, more rows become scrollable so all rows
    /// remain reachable. Sorting and filtering may change which rows are
    /// at the top. The default is zero.
    pub fn frozen_rows(mut self, count: usize) -> Self {
        self.frozen_rows = count;
        self
    }

    /// Change the maximum number of leading frozen rows.
    pub fn set_frozen_rows(&mut self, count: usize, cx: &mut Context<Self>) {
        if self.frozen_rows != count {
            self.frozen_rows = count;
            cx.notify();
        }
    }

    /// The number of leading rows currently frozen in the laid-out viewport.
    /// Query it again after a resize or a change to the header or row height.
    pub fn frozen_row_count(&self, cx: &App) -> usize {
        if self.frozen_rows == 0 {
            return 0;
        }
        self.frozen_row_count_for(self.delegate.rows_count(cx), self.bounds.size.height)
    }

    fn frozen_row_count_for(&self, rows_count: usize, height: Pixels) -> usize {
        if self.frozen_rows == 0 {
            return 0;
        }
        let row_height = self.options.size.table_row_height();
        let body_height = (height - self.header_band_height()).max(px(0.));
        let capacity = (body_height / row_height).floor() as usize;
        let available = if rows_count > capacity {
            capacity.saturating_sub(1)
        } else {
            capacity
        };
        self.frozen_rows.min(rows_count).min(available)
    }

    fn scroll_body_to_row(&mut self, row_ix: usize, strategy: ScrollStrategy, cx: &App) {
        if self.frozen_rows > 0 && self.bounds.size.height == px(0.) {
            self.pending_scroll_to_row = Some((row_ix, strategy));
            return;
        }
        if let Some(index) = row_ix.checked_sub(self.frozen_row_count(cx)) {
            self.vertical_scroll_handle.scroll_to_item(index, strategy);
            self.scroll_requested = true;
        }
    }

    /// When we update columns or rows, we need to refresh the table.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.prepare_col_groups(cx);
        self.rows_changed(cx);
        cx.notify();
    }

    /// Scroll to the row at the given index.
    pub fn scroll_to_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        self.scroll_body_to_row(row_ix, ScrollStrategy::Top, cx);
        cx.notify();
    }

    // Scroll to the column at the given index.
    pub fn scroll_to_col(&mut self, col_ix: usize, cx: &mut Context<Self>) {
        let scrollable_cols = self.scrollable_cols();
        // Fixed columns are always in view.
        if col_ix < scrollable_cols.start || col_ix >= scrollable_cols.end {
            self.pending_scroll_to_col = None;
            return;
        }
        let col_ix = col_ix.saturating_sub(scrollable_cols.start);

        // Resolve the offset immediately when the viewport width is known so
        // the header and body both render at the new offset on the very next
        // frame. Before the first layout the viewport width is still zero, so
        // defer resolution until `prepare_visible_body_cols` runs after header
        // prepaint populates `horizontal_scroll_handle.bounds()`.
        match self.horizontal_offset_for_col(col_ix) {
            Some(offset_x) => {
                self.pending_scroll_to_col = None;
                let mut offset = self.horizontal_scroll_handle.offset();
                offset.x = offset_x;
                self.horizontal_scroll_handle.set_offset(offset);
            }
            None => {
                self.pending_scroll_to_col = Some(col_ix);
            }
        }

        self.scroll_requested = true;
        cx.notify();
    }

    /// The horizontal scroll offset that brings the scrollable (non-fixed)
    /// column at `col_ix` fully into view.
    ///
    /// This mirrors the nearest-edge behavior of [`VirtualListScrollHandle::scroll_to_item`]
    /// with [`ScrollStrategy::Top`]: an already visible column keeps the current
    /// offset, otherwise the column is aligned to the edge it overflows. Both
    /// of those move the offset towards a column that exists, so the result
    /// never runs past the content and needs no extra clamping.
    ///
    /// Returns `None` when the viewport size is not known yet, or when `col_ix`
    /// is out of range.
    fn horizontal_offset_for_col(&self, col_ix: usize) -> Option<Pixels> {
        let viewport_width = self.horizontal_scroll_handle.bounds().size.width;
        self.horizontal_offset_for_col_in(col_ix, self.scrollable_cols(), viewport_width)
    }

    fn horizontal_offset_for_col_in(
        &self,
        col_ix: usize,
        scrollable_cols: Range<usize>,
        viewport_width: Pixels,
    ) -> Option<Pixels> {
        if viewport_width <= px(0.) || col_ix >= scrollable_cols.len() {
            return None;
        }

        let base = *self.col_origins.get(scrollable_cols.start)?;
        let abs_col_ix = scrollable_cols.start + col_ix;
        let col_left = *self.col_origins.get(abs_col_ix)? - base;
        let col_right = *self.col_origins.get(abs_col_ix + 1)? - base;
        let offset_x = self.horizontal_scroll_handle.offset().x;

        Some(if col_left + offset_x < px(0.) {
            -col_left
        } else if col_right + offset_x > viewport_width {
            viewport_width - col_right
        } else {
            offset_x
        })
    }

    /// Returns the current selection as one value.
    ///
    /// A selected cell reports as [`TableSelection::Cell`] only; use
    /// `selected_cell().map(|(row_ix, _)| row_ix)` when the cell's row is wanted.
    pub fn selection(&self) -> TableSelection {
        if let Some(row_ix) = self.selected_row() {
            TableSelection::Row(row_ix)
        } else if let Some(col_ix) = self.selected_col() {
            TableSelection::Column(col_ix)
        } else if let Some((row_ix, col_ix)) = self.selected_cell() {
            TableSelection::Cell(row_ix, col_ix)
        } else {
            TableSelection::None
        }
    }

    /// Returns the selected row index.
    ///
    /// `Some` only when a row itself is selected; a selected cell does not
    /// count, see [`TableState::selection`].
    ///
    /// With [`Self::multiple`], the lead row while it is selected; see
    /// [`Self::selected_rows`] for every selected row.
    pub fn selected_row(&self) -> Option<usize> {
        self.selected_row.filter(|_| {
            self.selection_mode.is_row()
                && (!self.is_multiple()
                    || self
                        .selection
                        .lead()
                        .is_some_and(|lead| self.selection.contains(lead)))
        })
    }

    /// Sets the selected row to the given index.
    ///
    /// This does not scroll; call [`TableState::scroll_to_row`] to reveal the
    /// row. Clicks and keyboard navigation still scroll the selection into view.
    pub fn set_selected_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        self.select_row(row_ix, false, cx);
    }

    /// The row a key selects when it moves on to `row_ix`. The row it moves on
    /// from may be gone, which leaves `row_ix` past the last row; `None` when
    /// the table has no rows.
    fn existing_row(&self, row_ix: usize, cx: &App) -> Option<usize> {
        let last_row = self.delegate.rows_count(cx).checked_sub(1)?;
        Some(row_ix.min(last_row))
    }

    /// Selects a row; with `scroll`, as a click or a key does, which only reach
    /// the rows the table has.
    pub(super) fn select_row(&mut self, mut row_ix: usize, scroll: bool, cx: &mut Context<Self>) {
        if scroll {
            let Some(existing) = self.existing_row(row_ix, cx) else {
                return;
            };
            row_ix = existing;
        }
        if self.is_multiple() {
            self.change_selection(row_ix, scroll, cx, |selection, rows| {
                selection.select_only(row_ix, rows)
            });
            return;
        }
        let is_down = match self.selected_row {
            Some(selected_row) => row_ix > selected_row,
            None => true,
        };

        self.selection_mode = SelectionMode::Row;
        self.right_clicked_row = None;
        self.selected_row = Some(row_ix);
        self.selected_row_key = (row_ix < self.delegate.rows_count(cx))
            .then(|| self.delegate.row_key(row_ix, cx))
            .flatten();
        if scroll {
            self.scroll_body_to_row(
                row_ix,
                if is_down {
                    ScrollStrategy::Bottom
                } else {
                    ScrollStrategy::Top
                },
                cx,
            );
        }
        cx.emit(TableEvent::SelectRow(row_ix));
        cx.emit(TableEvent::RightClickedRow(None));
        cx.notify();
    }

    /// Returns the row that has been right clicked.
    pub fn right_clicked_row(&self) -> Option<usize> {
        self.right_clicked_row
    }

    /// Returns the cell that has been right clicked, as `(row_ix, col_ix)`.
    pub fn right_clicked_cell(&self) -> Option<(usize, usize)> {
        self.right_clicked_cell
    }

    /// Opens the selected row's menu at that row, scrolling it into view; without a selected row the action propagates.
    pub(super) fn action_show_context_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = self
            .selected_row()
            .filter(|row_ix| *row_ix < self.delegate.rows_count(cx))
            .and_then(|row_ix| Some((row_ix, self.reveal_row(row_ix, cx)?)))
            .is_some_and(|(row_ix, at)| {
                self.row_menu_row = Some(row_ix);
                open_at_position(&self.row_menu, at, window, cx)
            });
        if opened {
            cx.notify();
        } else {
            self.row_menu_row = None;
            cx.propagate();
        }
    }

    /// Window position of the row near the body's start edge, after scrolling it into view at once: a deferred scroll
    /// lands a frame too late to place the menu. `None` before the body is laid out.
    fn reveal_row(&self, row_ix: usize, cx: &App) -> Option<Point<Pixels>> {
        let handle = self.vertical_scroll_handle.0.borrow().base_handle.clone();
        let body = handle.bounds();
        if body.size.height <= px(0.) {
            return None;
        }
        let row_height = self.options.size.table_row_height();
        let frozen = self.frozen_row_count(cx);
        let center = if let Some(list_ix) = row_ix.checked_sub(frozen) {
            let (top, bottom) = (
                row_height * list_ix as f32,
                row_height * (list_ix + 1) as f32,
            );
            let offset = handle.offset();
            let scrolled = -offset.y;
            let y = if top < scrolled {
                -top
            } else if bottom > scrolled + body.size.height {
                body.size.height - bottom
            } else {
                offset.y
            }
            .clamp(-handle.max_offset().y, px(0.));
            handle.set_offset(point(offset.x, y));
            body.top() + y + top + row_height / 2.
        } else {
            // A frozen row stays where it is, above the list.
            body.top() - row_height * (frozen - row_ix) as f32 + row_height / 2.
        };
        let inset = ROW_MENU_INSET.min(body.size.width / 2.);
        let x = if gpui_base::LayoutDirection::global(cx).is_rtl() {
            body.right() - inset
        } else {
            body.left() + inset
        };
        Some(point(x, center))
    }

    /// Set or clear the right-clicked row state.
    ///
    /// Pass `None` to clear — useful when opening a header context menu
    /// to prevent the row context menu from appearing simultaneously.
    pub fn set_right_clicked_row(&mut self, row: Option<usize>, cx: &mut Context<Self>) {
        self.right_clicked_row = row;
        cx.notify();
    }

    /// Returns the selected column index.
    ///
    /// `Some` only when a column itself is selected; a selected cell does not
    /// count, see [`TableState::selection`].
    pub fn selected_col(&self) -> Option<usize> {
        self.selected_col
            .filter(|_| self.selection_mode.is_column())
    }

    /// Sets the selected col to the given index.
    ///
    /// This does not scroll; call [`TableState::scroll_to_col`] to reveal the
    /// column. Clicks and keyboard navigation still scroll the selection into view.
    pub fn set_selected_col(&mut self, col_ix: usize, cx: &mut Context<Self>) {
        self.select_col(col_ix, false, cx);
    }

    fn select_col(&mut self, col_ix: usize, scroll: bool, cx: &mut Context<Self>) {
        self.clear_multiple(cx);
        self.selection_mode = SelectionMode::Column;
        self.selected_col = Some(col_ix);
        if scroll {
            self.scroll_to_col(col_ix, cx);
        }
        cx.emit(TableEvent::SelectColumn(col_ix));
        cx.notify();
    }

    /// Returns the selected cell as `(row_ix, col_ix)`.
    ///
    /// `Some` only when a cell is selected; see [`TableState::selection`].
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some((row_ix, col_ix)) = table_state.read(cx).selected_cell() {
    ///     println!("Selected cell: ({}, {})", row_ix, col_ix);
    /// }
    /// ```
    pub fn selected_cell(&self) -> Option<(usize, usize)> {
        self.selected_cell.filter(|_| self.selection_mode.is_cell())
    }

    /// The rows and the columns of the selected cells, or `None` when no cell is
    /// selected.
    ///
    /// With [`Self::multiple`], Shift selects every cell between the one last
    /// selected without it and [`Self::selected_cell`], and a drag every cell from
    /// the pressed one. Otherwise this is one cell.
    /// A column in between that is not [`selectable`](Column::selectable) is part of
    /// the range, though its cells are not selected.
    ///
    /// The range stays in its place when the rows are sorted. With
    /// [`Self::multiple`], [`Self::refresh`] takes the rows and columns that are
    /// gone out of it; a single cell stays as it is.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some((rows, cols)) = table_state.read(cx).selected_cells() {
    ///     println!("rows {rows:?}, columns {cols:?}");
    /// }
    /// ```
    pub fn selected_cells(&self) -> Option<(Range<usize>, Range<usize>)> {
        let lead = self.selected_cell()?;
        let anchor = self.cell_anchor.unwrap_or(lead);
        Some((
            lead.0.min(anchor.0)..lead.0.max(anchor.0) + 1,
            lead.1.min(anchor.1)..lead.1.max(anchor.1) + 1,
        ))
    }

    fn is_cell_selected(&self, row_ix: usize, col_ix: usize) -> bool {
        self.selected_cell() == Some((row_ix, col_ix))
            || self.is_col_selectable(col_ix)
                && self
                    .selected_cells()
                    .is_some_and(|(rows, cols)| rows.contains(&row_ix) && cols.contains(&col_ix))
    }

    /// Sets the selected cell to the given row and column indices.
    ///
    /// This method:
    /// - Switches the table to cell selection mode
    /// - Does not scroll; call [`TableState::scroll_to_row`] and
    ///   [`TableState::scroll_to_col`] to reveal the cell
    /// - Emits a [`TableEvent::SelectCell`] event
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // Select the cell at row 5, column 3
    /// table_state.update(cx, |state, cx| {
    ///     state.set_selected_cell(5, 3, cx);
    /// });
    /// ```
    pub fn set_selected_cell(&mut self, row_ix: usize, col_ix: usize, cx: &mut Context<Self>) {
        self.select_cell(row_ix, col_ix, false, cx);
    }

    fn select_cell(
        &mut self,
        mut row_ix: usize,
        col_ix: usize,
        scroll: bool,
        cx: &mut Context<Self>,
    ) {
        if scroll {
            let Some(existing) = self.existing_row(row_ix, cx) else {
                return;
            };
            row_ix = existing;
            self.scroll_to_cell(row_ix, col_ix, cx);
        }
        self.change_cells((row_ix, col_ix), (row_ix, col_ix), cx);
    }

    /// Moves the lead of a range of cells, keeping its anchor.
    fn extend_cells(&mut self, row_ix: usize, col_ix: usize, cx: &mut Context<Self>) {
        let anchor = self.cell_anchor.or(self.selected_cell);
        self.scroll_to_cell(row_ix, col_ix, cx);
        self.change_cells(anchor.unwrap_or((row_ix, col_ix)), (row_ix, col_ix), cx);
    }

    fn scroll_to_cell(&mut self, row_ix: usize, col_ix: usize, cx: &mut Context<Self>) {
        self.scroll_body_to_row(row_ix, ScrollStrategy::Center, cx);
        self.scroll_to_col(col_ix, cx);
    }

    /// Selects the cells between `anchor` and `lead`.
    fn change_cells(
        &mut self,
        anchor: (usize, usize),
        lead: (usize, usize),
        cx: &mut Context<Self>,
    ) {
        let rows_cleared = self.clear_rows(cx);
        let before = self.selected_cell().zip(self.cell_anchor);
        self.selection_mode = SelectionMode::Cell;
        self.selected_cell = Some(lead);
        self.cell_anchor = Some(anchor);
        self.right_clicked_cell = None;

        cx.emit(TableEvent::SelectCell(lead.0, lead.1));
        let cells_changed = self.is_multiple() && before != Some((lead, anchor));
        self.selection_changed(rows_cleared || cells_changed, true, cx);
    }

    /// Sets the selection as one value; [`TableSelection::None`] clears it.
    ///
    /// Like the matching `set_selected_*` it does not scroll, and emits as the matching `set_selected_*` or
    /// [`TableState::clear_selection`] call would.
    pub fn set_selection(&mut self, selection: TableSelection, cx: &mut Context<Self>) {
        match selection {
            TableSelection::None => self.clear_selection(cx),
            TableSelection::Row(row_ix) => self.set_selected_row(row_ix, cx),
            TableSelection::Column(col_ix) => self.set_selected_col(col_ix, cx),
            TableSelection::Cell(row_ix, col_ix) => self.set_selected_cell(row_ix, col_ix, cx),
        }
    }

    /// Clear the selection of the table.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.clear_multiple(cx);
        self.selection_mode = SelectionMode::Row;
        self.selected_row = None;
        self.selected_row_key = None;
        self.selected_col = None;
        self.selected_cell = None;
        self.cell_anchor = None;
        cx.emit(TableEvent::ClearSelection);
        cx.notify();
    }

    /// Returns the visible range of the rows and columns.
    ///
    /// See [`TableVisibleRange`].
    pub fn visible_range(&self) -> &TableVisibleRange {
        &self.visible_range
    }

    /// Dump the header row of the table.
    ///
    /// Batched exporters can read the headers once with this, then stream the
    /// rows with [`Self::dump_range`].
    pub fn headers(&self, cx: &App) -> Vec<String> {
        let columns_count = self.delegate.columns_count(cx);
        let mut headers = Vec::with_capacity(columns_count);
        for col_ix in 0..columns_count {
            let column = self.delegate.column(col_ix, cx);
            headers.push(column.name.to_string());
        }

        headers
    }

    /// Dump table data.
    ///
    /// Returns a tuple of (headers, rows) where each row is a vector of cell values.
    ///
    /// This materializes the complete table in memory. For large tables, prefer
    /// [`Self::dump_range`] and process rows in batches.
    pub fn dump(&self, cx: &App) -> (Vec<String>, Vec<Vec<String>>) {
        self.dump_range(0..self.delegate.rows_count(cx), cx)
    }

    /// Dump table data for the specified row range.
    ///
    /// Returns the same `(headers, rows)` shape as [`Self::dump`], with only
    /// the rows inside the clamped range.
    ///
    /// The requested range is clamped to the table's current row count. For
    /// large tables, callers can invoke this repeatedly with bounded ranges.
    pub fn dump_range(&self, range: Range<usize>, cx: &App) -> (Vec<String>, Vec<Vec<String>>) {
        let columns_count = self.delegate.columns_count(cx);
        let rows_count = self.delegate.rows_count(cx);
        let start = range.start.min(rows_count);
        let end = range.end.min(rows_count).max(start);

        let mut rows = Vec::with_capacity(end - start);
        for row_ix in start..end {
            let mut row = Vec::with_capacity(columns_count);
            for col_ix in 0..columns_count {
                row.push(self.delegate.cell_text(row_ix, col_ix, cx));
            }
            rows.push(row);
        }

        (self.headers(cx), rows)
    }

    /// Re-compute the header layout from the current delegate.
    ///
    /// Call this after changing delegate state that affects `group_headers`.
    pub fn refresh_header_layout(&mut self, cx: &mut Context<Self>) {
        self.update_header_layout(cx);
        cx.notify();
    }

    fn rebuild_col_origins(&mut self) {
        self.col_origins.clear();
        self.col_origins.reserve(self.col_groups.len() + 1);
        let mut cumulative = px(0.);
        self.col_origins.push(cumulative);
        for col in &self.col_groups {
            cumulative += col.width;
            self.col_origins.push(cumulative);
        }
    }

    fn prepare_col_groups(&mut self, cx: &mut Context<Self>) {
        self.col_groups = (0..self.delegate.columns_count(cx))
            .map(|col_ix| {
                let column = self.delegate().column(col_ix, cx);
                ColGroup {
                    width: column.width,
                    bounds: Bounds::default(),
                    column,
                    resize_handle_group: SharedString::from(format!("resizable-handle:{}", col_ix)),
                    fill: self.delegate().fill_column(col_ix, cx),
                }
            })
            .collect();

        if let Some(columns) = &mut self.sort_columns {
            columns.retain(|(key, _)| {
                self.col_groups
                    .iter()
                    .any(|group| group.column.key == *key && group.column.sort.is_some())
            });
        }
        if !self.apply_fill_columns(cx) {
            self.rebuild_col_origins();
            self.update_header_layout(cx);
        }
    }

    /// Whether any of `scrollable_cols` fills the width the others leave.
    /// Fixed columns keep their own width.
    fn has_fill_cols(&self, scrollable_cols: Range<usize>) -> bool {
        self.col_groups[scrollable_cols].iter().any(|col| col.fill)
    }

    /// Divide the width the other scrollable columns leave among the fill
    /// columns, the way the header's flex layout does. Returns whether a
    /// width changed.
    ///
    /// The header lays its fill columns out itself and reports their widths
    /// back, so a resized table is right in the same frame. This covers what
    /// that cannot: widths read before the next frame, and fill columns
    /// scrolled out of the header.
    fn apply_fill_columns(&mut self, cx: &mut Context<Self>) -> bool {
        let viewport_width = self.horizontal_scroll_handle.bounds().size.width;
        self.fill_viewport_width = viewport_width;
        if viewport_width <= px(0.) {
            return false;
        }

        let mut remaining = viewport_width;
        let mut fill_cols: SmallVec<[usize; 4]> = SmallVec::new();
        for col_ix in self.scrollable_cols() {
            let col = &self.col_groups[col_ix];
            if col.fill {
                fill_cols.push(col_ix);
            } else {
                remaining -= col.width;
            }
        }

        // A column whose `min_width` is more than an even share keeps its
        // `min_width`, which leaves less for the rest, so share again until
        // every column left takes the share.
        let mut widths: SmallVec<[(usize, Pixels); 4]> = SmallVec::new();
        while !fill_cols.is_empty() {
            let share = remaining.max(px(0.)) / fill_cols.len() as f32;
            let count = fill_cols.len();
            fill_cols.retain(|col_ix| {
                let min_width = self.col_groups[*col_ix].column.min_width;
                if min_width > share {
                    remaining -= min_width;
                    widths.push((*col_ix, min_width));
                }
                min_width <= share
            });
            if fill_cols.len() == count {
                widths.extend(fill_cols.drain(..).map(|col_ix| (col_ix, share)));
            }
        }

        let mut changed = false;
        for (col_ix, width) in widths {
            let col = &mut self.col_groups[col_ix];
            if (col.width - width).abs() > px(0.01) {
                col.width = width;
                changed = true;
            }
        }

        if changed {
            self.rebuild_col_origins();
            self.update_header_layout(cx);
        }
        changed
    }

    fn update_header_layout(&mut self, cx: &mut Context<Self>) {
        let group_rows = self.delegate.group_headers(cx);

        let mut layout = match group_rows.as_ref() {
            Some(rows) => Vec::with_capacity(rows.len() + 1),
            None => Vec::with_capacity(1),
        };

        if let Some(group_rows) = group_rows {
            for row in group_rows {
                let mut cell_row = Vec::with_capacity(row.len());
                let mut current_leaf_ix = 0;
                for group in row {
                    let mut width = px(0.);
                    let start_leaf_col_ix = current_leaf_ix;
                    for i in 0..group.span {
                        if current_leaf_ix + i < self.col_groups.len() {
                            width += self.col_groups[current_leaf_ix + i].width;
                        }
                    }
                    current_leaf_ix += group.span;
                    cell_row.push(HeaderCell {
                        label: group.label.clone(),
                        width,
                        col_span: group.span,
                        is_leaf: false,
                        leaf_col_ix: None,
                        start_leaf_col_ix,
                    });
                }
                layout.push(cell_row);
            }
        }

        let mut leaf_row = Vec::with_capacity(self.col_groups.len());
        for (ix, group) in self.col_groups.iter().enumerate() {
            leaf_row.push(HeaderCell {
                label: group.column.name.clone(),
                width: group.width,
                col_span: 1,
                is_leaf: true,
                leaf_col_ix: Some(ix),
                start_leaf_col_ix: ix,
            });
        }
        layout.push(leaf_row);

        self.header_layout = layout;
    }

    fn fixed_cols_count(&self, side: ColumnFixed) -> usize {
        if !self.col_fixed {
            return 0;
        }

        self.col_groups
            .iter()
            .filter(|col| col.column.fixed == Some(side))
            .count()
    }

    /// The columns between the left and right fixed columns, which scroll
    /// horizontally.
    ///
    /// Left-fixed columns are the leading ones and right-fixed columns the
    /// trailing ones, so this is everything in between.
    fn scrollable_cols(&self) -> Range<usize> {
        let total = self.col_groups.len();
        let left = self.fixed_cols_count(ColumnFixed::Left).min(total);
        let right = self.fixed_cols_count(ColumnFixed::Right).min(total - left);
        left..total - right
    }

    /// The fixed side of the column at `col_ix`, `None` for a scrollable column.
    fn col_fixed_side(&self, col_ix: usize) -> Option<ColumnFixed> {
        let scrollable_cols = self.scrollable_cols();
        if col_ix < scrollable_cols.start {
            Some(ColumnFixed::Left)
        } else if col_ix >= scrollable_cols.end {
            Some(ColumnFixed::Right)
        } else {
            None
        }
    }

    /// One header row. An unset header height matches the body rows.
    fn header_row_height(&self) -> Pixels {
        self.options
            .header_row_height
            .unwrap_or(self.options.size.table_row_height())
    }

    /// Every header row, including column-group rows. An empty layout still
    /// reserves one row, matching the vertical scrollbar's top inset.
    fn header_band_height(&self) -> Pixels {
        self.header_row_height() * self.header_layout.len().max(1) as f32
    }

    fn page_item_count(&self, cx: &App) -> usize {
        let row_height = self.options.size.table_row_height();
        let body_height = self.bounds.size.height - self.header_band_height();
        let scrollable_height =
            (body_height - row_height * self.frozen_row_count(cx) as f32).max(px(0.));
        let count = (scrollable_height / row_height).floor() as usize;
        count.max(1)
    }

    fn on_row_right_click(
        &mut self,
        _: &MouseDownEvent,
        row_ix: Option<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.right_clicked_row = row_ix;
        self.right_clicked_cell = None;
        self.row_menu_row = None;
        cx.emit(TableEvent::RightClickedRow(row_ix));
    }

    fn on_cell_right_click(
        &mut self,
        _: &MouseDownEvent,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.cell_selectable {
            return;
        }

        cx.stop_propagation();
        self.right_clicked_cell = Some((row_ix, col_ix));
        self.right_clicked_row = None;
        cx.emit(TableEvent::RightClickedCell(row_ix, col_ix));
    }

    fn on_row_left_click(
        &mut self,
        e: &ClickEvent,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.row_selectable {
            return;
        }

        cx.stop_propagation();
        // Cells selected within one row are a press and a release on the row.
        if self.is_cell_drag_release() {
            return;
        }
        self.click_row(e, row_ix, cx);

        if e.click_count() == 2 {
            cx.emit(TableEvent::DoubleClickedRow(row_ix));
        }
    }

    /// Whether a click on a row selects it, see `select_on_modifier_click`.
    fn selects_row_on_click(&self, e: &ClickEvent, cx: &App) -> bool {
        let modifiers = e.modifiers();
        self.select_on_modifier_click || !(modifiers.secondary(cx) || modifiers.shift)
    }

    fn on_col_head_click(&mut self, col_ix: usize, _: &mut Window, cx: &mut Context<Self>) {
        if !self.col_selectable {
            return;
        }

        let Some(col_group) = self.col_groups.get(col_ix) else {
            return;
        };

        if !col_group.column.selectable {
            return;
        }

        self.select_col(col_ix, true, cx)
    }

    fn on_cell_click(
        &mut self,
        e: &ClickEvent,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.cell_selectable {
            return;
        }

        cx.stop_propagation();

        if self.is_cell_drag_release() {
            return;
        }

        // A column can opt out of selection, e.g. an action column of buttons
        // or checkboxes: its cells never become the selected cell.
        if !self
            .col_groups
            .get(col_ix)
            .map(|col_group| col_group.column.selectable)
            .unwrap_or(false)
        {
            return;
        }

        if e.modifiers().shift && self.is_multiple() && self.selected_cell().is_some() {
            self.extend_cells(row_ix, col_ix, cx);
            return;
        }

        let is_double_click = e.click_count() == 2;

        // When the row header column is hidden, a single click on the
        // already-selected cell escalates the selection to the entire row —
        // giving users a way to pick rows without the dedicated header column.
        // Double-clicks are passed through to `DoubleClickedCell` and never
        // trigger the escalation.
        let cell = Some((row_ix, col_ix));
        let is_reselect = self.selected_cell() == cell && self.cell_anchor == cell;
        let should_escalate_to_row = !self.row_header
            && self.row_selectable
            && is_reselect
            && !is_double_click
            && self.selects_row_on_click(e, cx);
        if should_escalate_to_row {
            self.select_row(row_ix, true, cx);
            return;
        }

        self.select_cell(row_ix, col_ix, true, cx);

        if is_double_click {
            cx.emit(TableEvent::DoubleClickedCell(row_ix, col_ix));
        }
    }

    /// Remembers a press on a cell, for the case that the pointer drags on to
    /// another one. A press with Shift extends the range on release.
    fn on_cell_mouse_down(
        &mut self,
        e: &MouseDownEvent,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_multiple() || !self.is_col_selectable(col_ix) {
            return;
        }
        if e.modifiers.shift {
            // The release extends the range of cells, so the press extends no text.
            if self.selected_cell().is_some() && self.cell_anchor != Some((row_ix, col_ix)) {
                GlobalState::suppress_text_selection(cx);
            }
        } else {
            self.cell_drag = Some(CellDrag {
                anchor: (row_ix, col_ix),
                position: e.position,
                has_moved: false,
                window_id: window.window_handle().window_id(),
                scroll_x: AutoScroll::default(),
                scroll_y: AutoScroll::default(),
            });
            cx.notify();
        }
    }

    fn on_cell_drag_move(
        &mut self,
        e: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.pressed_button != Some(MouseButton::Left) || self.is_drag_of_content(window, cx) {
            self.end_cell_drag(cx);
            return;
        }
        let Some(drag) = &mut self.cell_drag else {
            return;
        };
        drag.position = e.position;
        self.select_to_drag(cx);
        self.scroll_with_drag(cx);
    }

    /// The wheel brings other cells to the pointer of a drag.
    fn on_cell_drag_wheel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_drag_of_content(window, cx) {
            self.end_cell_drag(cx);
        } else {
            self.select_to_drag(cx);
        }
    }

    /// Whether the press belongs to what is in the cell: an input takes the focus
    /// to select its text, and a draggable element is dragged itself.
    fn is_drag_of_content(&self, window: &Window, cx: &App) -> bool {
        !self.focus_handle.is_focused(window) || cx.has_active_drag()
    }

    /// Whether the click being handled is the end of a drag that selected cells.
    fn is_cell_drag_release(&self) -> bool {
        self.cell_drag.as_ref().is_some_and(|drag| drag.has_moved)
    }

    fn end_cell_drag(&mut self, cx: &mut Context<Self>) {
        if self.cell_drag.take().is_some() {
            cx.notify();
        }
    }

    /// The cell that the drag selects from. `None` when the rows or columns that
    /// went away took it with them, or the selection was cleared: the drag
    /// selects nothing more then.
    fn drag_anchor(&self, cx: &App) -> Option<(usize, usize)> {
        let drag = self.cell_drag.as_ref()?;
        if drag.has_moved {
            // The table keeps the range within the rows and columns there are.
            return self.selected_cell().and(self.cell_anchor);
        }
        let (row_ix, col_ix) = drag.anchor;
        (row_ix < self.delegate.rows_count(cx) && self.is_col_selectable(col_ix))
            .then_some(drag.anchor)
    }

    /// Selects the cells from the pressed one to the one at the pointer.
    fn select_to_drag(&mut self, cx: &mut Context<Self>) {
        let Some(anchor) = self.drag_anchor(cx) else {
            return;
        };
        let Some(drag) = &self.cell_drag else {
            return;
        };
        let has_moved = drag.has_moved;
        let Some(lead) = self.cell_at(drag.position, anchor, cx) else {
            return;
        };
        if !has_moved && lead == anchor {
            return;
        }
        if let Some(drag) = &mut self.cell_drag
            && !drag.has_moved
        {
            drag.has_moved = true;
            // Until here the drag may have selected text in the pressed cell.
            // Deferred, as clearing it can call back into the table.
            let window_id = drag.window_id;
            cx.defer(move |cx| TextSelection::clear_for_window(window_id, cx));
        }
        if self.selected_cell().zip(self.cell_anchor) != Some((lead, anchor)) {
            self.change_cells(anchor, lead, cx);
        }
    }

    /// Keeps scrolling while the pointer is at an edge of the scrollable cells
    /// or past it, faster the farther it is. At an edge, only once the drag has
    /// left the pressed row or column: along it, it stays where it is.
    fn scroll_with_drag(&mut self, cx: &mut Context<Self>) {
        let rows = self.vertical_scroll_handle.0.borrow().base_handle.bounds();
        let cols = self.horizontal_scroll_handle.bounds();
        let scrollable = self.scrollable_cols();
        let frozen = self.frozen_row_count(cx);
        let anchor = self.drag_anchor(cx);
        let selected = self.selected_cell();
        let Some(drag) = &mut self.cell_drag else {
            return;
        };

        let Point { x, y } = drag.position;
        let lead = if drag.has_moved { selected } else { anchor };
        let (has_left_row, has_left_col) =
            anchor.zip(lead).map_or((false, false), |(anchor, lead)| {
                (anchor.0 != lead.0, anchor.1 != lead.1)
            });
        // `AutoScroll` measures along the y axis.
        let delta = |at: Pixels, start: Pixels, end: Pixels, has_left: bool| {
            let bounds = Bounds::from_corners(point(px(0.), start), point(px(0.), end));
            AutoScroll::compute_delta(at, bounds).filter(|_| has_left || at < start || at > end)
        };
        // From a fixed cell, the other ones on its side are in reach as they are.
        let delta_x = anchor
            .filter(|(_, col_ix)| {
                let is_among_fixed = x < cols.left() && *col_ix < scrollable.start
                    || x > cols.right() && *col_ix >= scrollable.end;
                !is_among_fixed
            })
            .and_then(|_| delta(x, cols.left(), cols.right(), has_left_col));
        let delta_y = anchor
            .filter(|(row_ix, _)| !(y < rows.top() && *row_ix < frozen))
            .and_then(|_| delta(y, rows.top(), rows.bottom(), has_left_row));

        drag.scroll_x.set(delta_x, cx, |delta, table, cx| {
            let handle = table.horizontal_scroll_handle.clone();
            table.scroll_drag(&handle, point(delta, px(0.)), cx);
        });
        drag.scroll_y.set(delta_y, cx, |delta, table, cx| {
            let handle = table.vertical_scroll_handle.0.borrow().base_handle.clone();
            table.scroll_drag(&handle, point(px(0.), delta), cx);
        });
    }

    /// Scrolls by `delta` and selects the cells that come to the pointer.
    fn scroll_drag(&mut self, handle: &ScrollHandle, delta: Point<Pixels>, cx: &mut Context<Self>) {
        if self.drag_anchor(cx).is_none() {
            return;
        }
        let (offset, max) = (handle.offset(), handle.max_offset());
        let scrolled = point(
            (offset.x - delta.x).clamp(-max.x, px(0.)),
            (offset.y - delta.y).clamp(-max.y, px(0.)),
        );
        if scrolled != offset {
            handle.set_offset(scrolled);
            cx.notify();
        }
        self.select_to_drag(cx);
    }

    /// The cell that a drag from `anchor` reaches with the pointer at
    /// `position`: the one there, or the nearest one in view.
    ///
    /// Frozen rows and fixed columns are in reach once the cells next to them
    /// are scrolled all the way, so that a drag towards them scrolls first.
    fn cell_at(
        &self,
        position: Point<Pixels>,
        anchor: (usize, usize),
        cx: &App,
    ) -> Option<(usize, usize)> {
        let rows_count = self.delegate.rows_count(cx);
        let row_height = self.options.size.table_row_height();
        let row_at = |y: Pixels| (y / row_height).floor().max(0.) as usize;
        let handle = self.vertical_scroll_handle.0.borrow().base_handle.clone();
        let body = handle.bounds();
        let frozen = self.frozen_row_count(cx);
        let frozen_top = self.bounds.top() + self.header_band_height();
        let reaches_frozen = anchor.0 < frozen || handle.offset().y >= px(0.);
        let row_ix = if frozen == rows_count
            || position.y < frozen_top + row_height * frozen as f32 && reaches_frozen
        {
            row_at(position.y - frozen_top).min(frozen.checked_sub(1)?)
        } else {
            let y = position.y.min(body.bottom() - px(1.)).max(body.top());
            (frozen + row_at(y - body.top() - handle.offset().y)).min(rows_count.checked_sub(1)?)
        };

        let handle = &self.horizontal_scroll_handle;
        let viewport = handle.bounds();
        let scrolled = -handle.offset().x;
        let scrollable = self.scrollable_cols();
        let total = self.col_groups.len();
        let reaches_left = anchor.1 < scrollable.start || scrolled <= px(0.);
        let reaches_right =
            anchor.1 >= scrollable.end || scrolled + px(0.5) >= handle.max_offset().x;
        // The columns there, and how far into them the pointer is.
        let fixed_left = self.fixed_head_cols_bounds;
        let fixed_right = self.fixed_right_head_cols_bounds;
        let (cols, x) = if scrollable.start > 0 && position.x < fixed_left.right() && reaches_left {
            (0..scrollable.start, position.x - fixed_left.left())
        } else if scrollable.end < total && position.x >= fixed_right.left() && reaches_right {
            (scrollable.end..total, position.x - fixed_right.left())
        } else {
            let x = position
                .x
                .min(viewport.right() - px(1.))
                .max(viewport.left());
            (scrollable, x - viewport.left() + scrolled)
        };
        let x = x + *self.col_origins.get(cols.start)?;
        let ends = self.col_origins.get(cols.start + 1..=cols.end)?;
        let col_ix = cols.start + ends.partition_point(|end| *end <= x);
        let col_ix = col_ix.min(cols.end.checked_sub(1)?);
        // A column that opts out of selection leaves the range at the one before it.
        let col_ix = if self.is_col_selectable(col_ix) {
            col_ix
        } else {
            self.nearest_selectable_col(col_ix, col_ix < anchor.1)?
        };
        Some((row_ix, col_ix))
    }

    fn has_selection(&self, cx: &App) -> bool {
        self.selection() != TableSelection::None || self.selected_row_count(cx) > 0
    }

    /// Whether column `col_ix` participates in selection, see
    /// [`Column::selectable`].
    fn is_col_selectable(&self, col_ix: usize) -> bool {
        self.col_groups
            .get(col_ix)
            .is_some_and(|group| group.column.selectable)
    }

    /// The first column that participates in selection.
    fn first_selectable_col(&self) -> Option<usize> {
        (0..self.col_groups.len()).find(|ix| self.is_col_selectable(*ix))
    }

    /// The last column that participates in selection.
    fn last_selectable_col(&self) -> Option<usize> {
        (0..self.col_groups.len())
            .rev()
            .find(|ix| self.is_col_selectable(*ix))
    }

    /// The next column from `current` in direction `next` that participates in
    /// selection, without wrapping around.
    fn nearest_selectable_col(&self, current: usize, next: bool) -> Option<usize> {
        if next {
            (current + 1..self.col_groups.len()).find(|ix| self.is_col_selectable(*ix))
        } else {
            (0..current).rev().find(|ix| self.is_col_selectable(*ix))
        }
    }

    /// The column to move to from `current` in direction `next`, skipping the
    /// columns that opt out of selection. Wraps around once when
    /// `loop_selection` is on, and returns `None` when no column can be
    /// selected.
    fn adjacent_selectable_col(&self, current: usize, next: bool) -> Option<usize> {
        let count = self.col_groups.len();
        if count == 0 {
            return None;
        }
        let current = current.min(count - 1);
        self.nearest_selectable_col(current, next).or_else(|| {
            if !self.loop_selection {
                return None;
            }
            if next {
                (0..=current).find(|ix| self.is_col_selectable(*ix))
            } else {
                (current..count)
                    .rev()
                    .find(|ix| self.is_col_selectable(*ix))
            }
        })
    }

    /// Select the first cell whose column participates in selection, for a
    /// keyboard action with nothing selected.
    fn select_first_cell(&mut self, cx: &mut Context<Self>) {
        if let Some(col_ix) = self.first_selectable_col() {
            self.select_cell(0, col_ix, true, cx);
        }
    }

    pub(super) fn action_cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_selection(cx) {
            self.clear_selection(cx);
            return;
        }
        cx.propagate();
    }

    pub(super) fn action_select_prev(
        &mut self,
        _: &SelectUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows_count = self.delegate.rows_count(cx);
        if rows_count < 1 {
            return;
        }

        // Cell selection mode: move up within the same column
        if self.selection_mode.is_cell() {
            if let Some((row_ix, col_ix)) = self.selected_cell {
                let new_row = if row_ix > 0 {
                    row_ix.saturating_sub(1)
                } else if self.loop_selection {
                    rows_count.saturating_sub(1)
                } else {
                    row_ix
                };
                self.select_cell(new_row, col_ix, true, cx);
            } else {
                // No cell selected, select the first selectable cell
                self.select_first_cell(cx);
            }
            return;
        }

        // Row selection mode
        if !self.row_selectable {
            return;
        }
        if self.is_multiple() {
            self.sync_lead(cx);
        }
        let mut selected_row = self.selected_row.unwrap_or(0);
        if selected_row > 0 {
            selected_row = selected_row.saturating_sub(1);
        } else {
            if self.loop_selection {
                selected_row = rows_count.saturating_sub(1);
            }
        }

        self.select_row(selected_row, true, cx);
    }

    pub(super) fn action_select_next(
        &mut self,
        _: &SelectDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows_count = self.delegate.rows_count(cx);
        if rows_count < 1 {
            return;
        }

        // Cell selection mode: move down within the same column
        if self.selection_mode.is_cell() {
            if let Some((row_ix, col_ix)) = self.selected_cell {
                let new_row = if row_ix < rows_count.saturating_sub(1) {
                    row_ix + 1
                } else if self.loop_selection {
                    0
                } else {
                    row_ix
                };
                self.select_cell(new_row, col_ix, true, cx);
            } else {
                // No cell selected, select the first selectable cell
                self.select_first_cell(cx);
            }
            return;
        }

        // Row selection mode
        if !self.row_selectable {
            return;
        }
        if self.is_multiple() {
            self.sync_lead(cx);
        }
        let selected_row = match self.selected_row {
            Some(selected_row) if selected_row < rows_count.saturating_sub(1) => selected_row + 1,
            Some(selected_row) => {
                if self.loop_selection {
                    0
                } else {
                    selected_row
                }
            }
            _ => 0,
        };

        self.select_row(selected_row, true, cx);
    }

    pub(super) fn action_select_first_column(
        &mut self,
        _: &SelectFirst,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Cell selection mode: move to the first selectable cell in the row
        if self.selection_mode.is_cell() {
            if let Some((row_ix, _)) = self.selected_cell {
                if let Some(col_ix) = self.first_selectable_col() {
                    self.select_cell(row_ix, col_ix, true, cx);
                }
            } else {
                // No cell selected, select first cell of first row
                self.select_first_cell(cx);
            }
            return;
        }

        // Row selection mode: Home goes to the first row, as in a list
        if self.selection_mode.is_row() && self.row_selectable {
            if self.delegate.rows_count(cx) > 0 {
                self.select_row(0, true, cx);
            }
            return;
        }

        // Column selection mode
        if !self.col_selectable {
            return;
        }
        if let Some(col_ix) = self.first_selectable_col() {
            self.select_col(col_ix, true, cx);
        }
    }

    pub(super) fn action_select_last_column(
        &mut self,
        _: &SelectLast,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let columns_count = self.delegate.columns_count(cx);

        // Cell selection mode: move to the last selectable cell in the row
        if self.selection_mode.is_cell() {
            let last = self
                .last_selectable_col()
                .unwrap_or_else(|| columns_count.saturating_sub(1));
            if let Some((row_ix, _)) = self.selected_cell {
                self.select_cell(row_ix, last, true, cx);
            } else {
                // No cell selected, select last cell of first row
                self.select_cell(0, last, true, cx);
            }
            return;
        }

        // Row selection mode: End goes to the last row, as in a list
        if self.selection_mode.is_row() && self.row_selectable {
            let rows_count = self.delegate.rows_count(cx);
            if rows_count > 0 {
                self.select_row(rows_count - 1, true, cx);
            }
            return;
        }

        // Column selection mode
        if !self.col_selectable {
            return;
        }
        let last = self
            .last_selectable_col()
            .unwrap_or_else(|| columns_count.saturating_sub(1));
        self.select_col(last, true, cx);
    }

    pub(super) fn action_select_page_up(
        &mut self,
        _: &SelectPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows_count = self.delegate.rows_count(cx);
        if rows_count == 0 {
            return;
        }

        let step = self.page_item_count(cx);

        // Cell selection mode: move up by page within the same column
        if self.selection_mode.is_cell() {
            if let Some((row_ix, col_ix)) = self.selected_cell {
                let target = row_ix.saturating_sub(step);
                self.select_cell(target, col_ix, true, cx);
            } else {
                // No cell selected, select the first selectable cell
                self.select_first_cell(cx);
            }
            return;
        }

        // Row selection mode
        if !self.row_selectable {
            return;
        }
        if self.is_multiple() {
            self.sync_lead(cx);
        }
        let current = self.selected_row.unwrap_or(0);
        let target = current.saturating_sub(step);
        self.select_row(target, true, cx);
    }

    pub(super) fn action_select_page_down(
        &mut self,
        _: &SelectPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows_count = self.delegate.rows_count(cx);
        if rows_count == 0 {
            return;
        }

        let step = self.page_item_count(cx);

        // Cell selection mode: move down by page within the same column
        if self.selection_mode.is_cell() {
            if let Some((row_ix, col_ix)) = self.selected_cell {
                let max_row = rows_count.saturating_sub(1);
                let target = (row_ix + step).min(max_row);
                self.select_cell(target, col_ix, true, cx);
            } else {
                // No cell selected, select the first selectable cell
                self.select_first_cell(cx);
            }
            return;
        }

        // Row selection mode
        if !self.row_selectable {
            return;
        }
        if self.is_multiple() {
            self.sync_lead(cx);
        }
        let current = self.selected_row.unwrap_or(0);
        let max_row = rows_count.saturating_sub(1);
        let target = (current + step).min(max_row);
        self.select_row(target, true, cx);
    }

    pub(super) fn action_select_prev_col(
        &mut self,
        _: &SelectPrevColumn,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Cell selection mode: move left within the same row
        if self.selection_mode.is_cell() {
            if let Some((row_ix, col_ix)) = self.selected_cell {
                let new_col = self
                    .adjacent_selectable_col(col_ix, false)
                    .unwrap_or(col_ix);
                self.select_cell(row_ix, new_col, true, cx);
            } else {
                // No cell selected, select the first selectable cell
                self.select_first_cell(cx);
            }
            return;
        }

        // Column selection mode
        if !self.col_selectable {
            return;
        }
        let selected_col = self.selected_col.unwrap_or(0);
        let new_col = self
            .adjacent_selectable_col(selected_col, false)
            .unwrap_or(selected_col);
        self.select_col(new_col, true, cx);
    }

    pub(super) fn action_select_next_col(
        &mut self,
        _: &SelectNextColumn,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Cell selection mode: move right within the same row
        if self.selection_mode.is_cell() {
            if let Some((row_ix, col_ix)) = self.selected_cell {
                let new_col = self.adjacent_selectable_col(col_ix, true).unwrap_or(col_ix);
                self.select_cell(row_ix, new_col, true, cx);
            } else {
                // No cell selected, select the first selectable cell
                self.select_first_cell(cx);
            }
            return;
        }

        // Column selection mode
        if !self.col_selectable {
            return;
        }
        let selected_col = self.selected_col.unwrap_or(0);
        let new_col = self
            .adjacent_selectable_col(selected_col, true)
            .unwrap_or(selected_col);
        self.select_col(new_col, true, cx);
    }

    /// Scroll table when mouse position is near the edge of the table bounds.
    fn scroll_table_by_col_resizing(
        &mut self,
        mouse_position: Point<Pixels>,
        col_group: &ColGroup,
    ) {
        // Do nothing if pos out of the table bounds right for avoid scroll to the right.
        if mouse_position.x > self.bounds.right() {
            return;
        }

        let mut offset = self.horizontal_scroll_handle.offset();
        let col_bounds = col_group.bounds;

        if mouse_position.x < self.bounds.left()
            && col_bounds.right() < self.bounds.left() + px(20.)
        {
            offset.x += px(1.);
        } else if mouse_position.x > self.bounds.right()
            && col_bounds.right() > self.bounds.right() - px(20.)
        {
            offset.x -= px(1.);
        }

        self.horizontal_scroll_handle.set_offset(offset);
    }

    /// The width column `col_ix` is drawn at now, or `None` past the last
    /// column.
    ///
    /// This is the table's own width, which follows a drag or a fit as it
    /// happens; the delegate's [`Column::width`] is read again only on
    /// [`Self::refresh`].
    pub fn col_width(&self, col_ix: usize) -> Option<Pixels> {
        self.col_groups.get(col_ix).map(|group| group.width)
    }

    /// Fits column `col_ix` to its content, as a double-click on its resize
    /// handle does.
    ///
    /// The width is [`TableDelegate::fit_column`] plus the cell padding,
    /// clamped to the column's `min_width` and `max_width`, and
    /// [`TableEvent::ColumnWidthsChanged`] is emitted when it changed. Returns
    /// whether the delegate gave a width: `false` when the column cannot be
    /// resized or the delegate answered `None`.
    pub fn fit_col(&mut self, col_ix: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_col_resizable(col_ix) {
            return false;
        }
        let Some(content) = self.delegate.fit_column(col_ix, window, cx) else {
            return false;
        };
        let padding = self
            .col_groups
            .get(col_ix)
            .and_then(|group| group.column.paddings)
            .unwrap_or_else(|| self.options.size.table_cell_padding());
        // Layout rounds a width to the nearest device pixel, and text even a
        // fraction of a pixel wider than its cell is truncated, so round every
        // part up to a whole device pixel.
        let scale_factor = window.scale_factor();
        let device_pixels = |length: Pixels| (f32::from(length) * scale_factor).ceil();
        let mut content_pixels = device_pixels(content);
        // Dividing back can land one ulp below the content at a fractional
        // scale, and the text is cut for that ulp too.
        if px(content_pixels / scale_factor) < content {
            content_pixels += 1.;
        }
        let width = content_pixels + device_pixels(padding.left) + device_pixels(padding.right);
        if self.resize_cols(col_ix, px(width / scale_factor), window, cx) {
            let new_widths = self.col_groups.iter().map(|g| g.width).collect();
            cx.emit(TableEvent::ColumnWidthsChanged(new_widths));
        }
        true
    }

    /// The `ix`` is the index of the col to resize,
    /// and the `size` is the new size for the col.
    ///
    /// Returns whether the width changed.
    fn resize_cols(
        &mut self,
        ix: usize,
        size: Pixels,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.col_resizable {
            return false;
        }

        let mut changed = false;
        let mut stopped_filling = false;
        if let Some(col_group) = self.col_groups.get_mut(ix) {
            if col_group.is_resizable() {
                let new_width = size
                    .max(col_group.column.min_width)
                    .min(col_group.column.max_width);
                // A width chosen by hand stays until the next `refresh`.
                stopped_filling = std::mem::take(&mut col_group.fill);
                if col_group.width != new_width {
                    col_group.width = new_width;
                    changed = true;
                }
            }
        }

        if changed || stopped_filling {
            if !self.apply_fill_columns(cx) {
                self.rebuild_col_origins();
                self.update_header_layout(cx);
            }
            cx.notify();
        }
        changed
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sortable {
            return;
        }

        let Some(column) = self.col_groups.get(col_ix).map(|group| &group.column) else {
            return;
        };
        let Some(sort) = column.sort else {
            return;
        };

        let next = |sort| match sort {
            ColumnSort::Ascending => ColumnSort::Default,
            ColumnSort::Descending => ColumnSort::Ascending,
            ColumnSort::Default => ColumnSort::Descending,
        };

        if let Some(columns) = &mut self.sort_columns {
            let index = columns.iter().position(|(key, _)| key == &column.key);
            let current = index.map_or(ColumnSort::Default, |index| columns[index].1);
            let sort = next(current);
            if !extend {
                columns.clear();
            }
            match (extend.then_some(index).flatten(), sort) {
                (Some(index), ColumnSort::Default) => {
                    columns.remove(index);
                }
                (Some(index), sort) => columns[index].1 = sort,
                (None, ColumnSort::Default) => {}
                (None, sort) => columns.push((column.key.clone(), sort)),
            }
            self.delegate.perform_multi_sort(columns, window, cx);
            self.rows_changed(cx);
            cx.notify();
            return;
        }

        let sort = next(sort);
        for (ix, col_group) in self.col_groups.iter_mut().enumerate() {
            if ix == col_ix {
                col_group.column.sort = Some(sort);
            } else {
                if col_group.column.sort.is_some() {
                    col_group.column.sort = Some(ColumnSort::Default);
                }
            }
        }

        self.delegate_mut().perform_sort(col_ix, sort, window, cx);
        self.rows_changed(cx);

        cx.notify();
    }

    /// The column at `col_ix` if it has `key`.
    fn column_group(&self, col_ix: usize, key: &SharedString) -> Option<&ColGroup> {
        let col_group = self.col_groups.get(col_ix)?;
        (col_group.column.key == *key).then_some(col_group)
    }

    fn move_column(
        &mut self,
        col_ix: usize,
        to_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if col_ix == to_ix {
            return;
        }

        self.delegate.move_column(col_ix, to_ix, window, cx);
        let col_group = self.col_groups.remove(col_ix);
        self.col_groups.insert(to_ix, col_group);
        self.rebuild_col_origins();
        // The group header cells hold the width they spanned when the layout
        // was built, so they follow the moved columns only when rebuilt.
        self.update_header_layout(cx);

        cx.emit(TableEvent::MoveColumn(col_ix, to_ix));
        cx.notify();
    }

    /// Resolve the insertion gap for a column-header drag at the window
    /// coordinate `x`, or `None` when dropping there would not move the
    /// dragged column at `drag_col_ix`.
    fn drag_gap_at(&self, x: Pixels, drag_col_ix: usize) -> Option<usize> {
        let scrollable_cols = self.scrollable_cols();

        // A column can only be reordered within its own region: rendering
        // pins the leading and trailing columns by count, so a cross-region
        // move would change which columns are pinned without updating their
        // `fixed` flags.
        let pointer_side = if scrollable_cols.start > 0 && x < self.fixed_head_cols_bounds.right() {
            Some(ColumnFixed::Left)
        } else if scrollable_cols.end < self.col_groups.len()
            && x >= self.fixed_right_head_cols_bounds.left()
        {
            Some(ColumnFixed::Right)
        } else {
            None
        };
        if self.col_fixed_side(drag_col_ix) != pointer_side {
            return None;
        }

        // Columns scrolled beneath the fixed regions keep stale bounds, so
        // resolve `x` against the fixed columns alone when it falls in either
        // region, and against the visible scrollable columns otherwise.
        let candidates = match pointer_side {
            Some(ColumnFixed::Left) => 0..scrollable_cols.start,
            Some(ColumnFixed::Right) => scrollable_cols.end..self.col_groups.len(),
            None => {
                self.calculate_visible_leaf_col_range(scrollable_cols, None)
                    .0
            }
        };

        // The gap sits after the last candidate column whose center is left of `x`.
        let mut gap = candidates.start;
        for ix in candidates {
            if x < self.col_groups[ix].bounds.center().x {
                break;
            }
            gap = ix + 1;
        }

        // No gap if dropping there would put the dragged column back to
        // where it already is.
        if gap == drag_col_ix || gap == drag_col_ix + 1 {
            None
        } else {
            Some(gap)
        }
    }

    /// Dispatch delegate's `load_more` method when the visible range is near the end.
    fn load_more_if_need(
        &mut self,
        rows_count: usize,
        visible_end: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let threshold = self.delegate.load_more_threshold();
        // Securely handle subtract logic to prevent attempt to subtract with overflow
        if visible_end >= rows_count.saturating_sub(threshold) {
            if !self.delegate.has_more(cx) {
                return;
            }

            self._load_more_task = cx.spawn_in(window, async move |view, window| {
                _ = view.update_in(window, |view, window, cx| {
                    view.delegate.load_more(window, cx);
                });
            });
        }
    }

    fn update_visible_range_if_need(
        &mut self,
        visible_range: Range<usize>,
        items: Range<usize>,
        axis: Axis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Skip when visible range is only 1 item, unless there is at most 1 item.
        // The visual_list will use first item to measure.
        if visible_range.len() <= 1 && items.len() > 1 {
            return;
        }

        let end = visible_range.end.clamp(items.start, items.end);
        let visible_range = visible_range.start.clamp(items.start, end)..end;
        // A range wholly past the last item is stale; the uniform list clamps its own scroll offset in prepaint.
        if visible_range.is_empty() && !items.is_empty() {
            return;
        }

        if axis == Axis::Vertical {
            if self.visible_range.rows == visible_range {
                return;
            }
            self.delegate_mut()
                .visible_rows_changed(visible_range.clone(), window, cx);
            self.visible_range.rows = visible_range;
        } else {
            if self.visible_range.cols == visible_range {
                return;
            }
            self.delegate_mut()
                .visible_columns_changed(visible_range.clone(), window, cx);
            self.visible_range.cols = visible_range;
        }
    }

    fn render_cell(
        &self,
        _row_ix: Option<usize>,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(col_group) = self.col_groups.get(col_ix) else {
            return div();
        };
        let is_rtl = gpui_base::LayoutDirection::global(cx).is_rtl();

        let col_width = col_group.width;
        let col_padding = col_group.column.paddings;

        div()
            .w(col_width)
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .table_cell_size(self.options.size)
            // Text alignment is inherited, so this aligns the header name and
            // the delegate's cell text without changing how cells lay out.
            // `Left`/`Right` read as start/end, so they swap right to left.
            .map(|this| match (col_group.column.align, is_rtl) {
                (TextAlign::Center, _) => this.text_center(),
                (TextAlign::Right, false) | (TextAlign::Left, true) => this.text_right(),
                (TextAlign::Right, true) => this.text_left(),
                _ => this,
            })
            .map(|this| match col_padding {
                Some(padding) => this
                    .pl(padding.left)
                    .pr(padding.right)
                    .pt(padding.top)
                    .pb(padding.bottom),
                None => this,
            })
    }

    /// Expose a body cell to assistive technology: its role, its column and
    /// the delegate's [`cell_label`](TableDelegate::cell_label).
    ///
    /// In cell selection mode the cell is a `GridCell` that reports whether it
    /// is selected; otherwise it is a plain `Cell`.
    fn a11y_cell<E>(&self, cell: E, row_ix: usize, col_ix: usize, window: &Window, cx: &App) -> E
    where
        E: gpui::StatefulInteractiveElement + FluentBuilder,
    {
        let cell = if self.cell_selectable {
            let is_lead = self.selected_cell() == Some((row_ix, col_ix));
            cell.role(gpui::Role::GridCell)
                .aria_selected(self.is_cell_selected(row_ix, col_ix))
                // While the table has focus, the selected cell (the lead of a
                // range) is the focused node for assistive technology.
                .when(is_lead && self.focus_handle.is_focused(window), |this| {
                    this.aria_active_descendant()
                })
        } else {
            cell.role(gpui::Role::Cell)
        };
        // Labels are only read through the accessibility tree, so skip
        // building them when no assistive technology is connected (tests
        // read them through test support).
        let label = if window.is_a11y_active() || cfg!(feature = "test-support") {
            self.delegate.cell_label(row_ix, col_ix, cx)
        } else {
            None
        };
        cell.aria_column_index(col_ix)
            .when_some(label, |this, label| this.aria_label(label))
    }

    /// Show Column selection style, when the column is selected and the selection state is Column.
    /// Note: When a cell is selected, column selection style is not shown.
    fn render_col_wrap(
        &self,
        _row_ix: Option<usize>,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let el = h_flex().h_full().flex_shrink_0();
        let selectable = self.col_selectable
            && self
                .col_groups
                .get(col_ix)
                .map(|col_group| col_group.column.selectable)
                .unwrap_or(false);

        // `selected_col()` is `None` outside column mode, so a selected cell
        // never leaves its column highlighted.
        if selectable && self.selected_col() == Some(col_ix) {
            el.bg(cx.theme().tokens.table_active)
        } else {
            el
        }
    }

    /// The other half of that band, for the boundary on the *left* of column
    /// `ix` — the one owned by column `ix - 1`.
    ///
    /// It is positioned absolutely so that reaching back over the boundary
    /// costs the header row no width, and it paints after this column's own
    /// cell so that it, and not a column reorder, receives the drag.
    fn render_leading_resize_handle(
        &self,
        ix: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // The first right-fixed column stays put while the column before it
        // resizes, so its edge would not follow the pointer; that column's
        // own handle remains.
        let is_fixed_right = |ix: usize| {
            self.col_fixed
                && self.col_groups.get(ix).and_then(|col| col.column.fixed)
                    == Some(ColumnFixed::Right)
        };
        let Some(prev) = ix.checked_sub(1).filter(|prev| {
            self.is_col_resizable(*prev) && (!is_fixed_right(ix) || is_fixed_right(*prev))
        }) else {
            return div().into_any_element();
        };

        self.resize_handle_band(prev, ("resizable-handle-leading", ix).into(), cx)
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .w(HANDLE_PADDING)
            .into_any_element()
    }

    /// The half of column `ix`'s resize handle that lies inside column `ix`,
    /// along with the hairline that marks the boundary.
    ///
    /// It is [`HANDLE_PADDING`] wide, like the half on the far side, so the
    /// grab area is symmetric about the boundary. The negative margin keeps
    /// the band's net contribution to the header row zero, and `justify_end`
    /// pins the hairline to the column edge.
    fn render_resize_handle(
        &self,
        ix: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !self.is_col_resizable(ix) {
            return div().into_any_element();
        }

        let group_id = &self.col_groups[ix].resize_handle_group;

        self.resize_handle_band(ix, ("resizable-handle", ix).into(), cx)
            .group(group_id.clone())
            .h_full()
            .w(HANDLE_PADDING)
            .ml(-HANDLE_PADDING)
            .justify_end()
            .items_center()
            .child(
                div()
                    .h_full()
                    .justify_center()
                    .bg(cx.theme().table_row_border)
                    .group_hover(group_id, |this| this.bg(cx.theme().border).h_full())
                    .w(px(1.)),
            )
            .into_any_element()
    }

    fn is_col_resizable(&self, ix: usize) -> bool {
        self.col_resizable
            && self
                .col_groups
                .get(ix)
                .map(|col| col.is_resizable())
                .unwrap_or(false)
    }

    /// The interactive band that drags the boundary on the right of column
    /// `ix`, carrying no styling that places or paints it.
    ///
    /// Paint order decides which element is offered a drag first: later
    /// siblings win, and a header cell starts a column reorder. So a single
    /// band straddling the boundary would lose its outer half to the next
    /// column's cell. Each boundary is covered by two bands instead, one in
    /// the `th` on either side, each rendered after that `th`'s own cell and
    /// so above everything it overlaps.
    fn resize_handle_band(
        &self,
        ix: usize,
        id: ElementId,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        h_flex()
            .id(id)
            .occlude()
            .cursor_col_resize()
            .on_drag_move(
                cx.listener(move |view, e: &DragMoveEvent<ResizeColumn>, window, cx| {
                    match e.drag(cx) {
                        ResizeColumn((entity_id, ix)) => {
                            if cx.entity_id() != *entity_id {
                                return;
                            }

                            // sync col widths into real widths
                            // TODO: Consider to remove this, this may not need now.
                            // for (_, col_group) in view.col_groups.iter_mut().enumerate() {
                            //     col_group.width = col_group.bounds.size.width;
                            // }

                            let ix = *ix;
                            if view.fitted_col == Some(ix) {
                                return;
                            }
                            let Some(origin) = view.resize_origin.clone() else {
                                return;
                            };
                            // The column may have gone away during the drag.
                            let Some(col_group) = view.column_group(ix, &origin.key).cloned()
                            else {
                                return;
                            };
                            view.resizing_col = Some(ix);

                            // The width at the press, plus how far the pointer
                            // has moved since. The column's left edge isn't a
                            // fixed point: it moves when the table scrolls,
                            // and the scroll offset clamps as the columns
                            // narrow.
                            view.resize_cols(
                                ix,
                                origin.width + (e.event.position.x - origin.x),
                                window,
                                cx,
                            );

                            // scroll the table if the drag is near the edge
                            view.scroll_table_by_col_resizing(e.event.position, &col_group);
                        }
                    };
                }),
            )
            .on_drag(ResizeColumn((cx.entity_id(), ix)), |drag, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| drag.clone())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, e: &MouseDownEvent, window, cx| {
                    view.resize_origin = view.col_groups.get(ix).map(|col_group| ResizeOrigin {
                        key: col_group.column.key.clone(),
                        x: e.position.x,
                        width: col_group.width,
                    });
                    if e.click_count == 1 {
                        view.fitted_col = None;
                    } else if e.click_count == 2 && view.fit_col(ix, window, cx) {
                        view.fitted_col = Some(ix);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.resize_origin = None;
                    if view.resizing_col.is_none() {
                        return;
                    }

                    view.resizing_col = None;

                    let new_widths = view.col_groups.iter().map(|g| g.width).collect();
                    cx.emit(TableEvent::ColumnWidthsChanged(new_widths));
                    cx.notify();
                }),
            )
    }

    /// The border on the inner edge of the fixed columns pinned to `side`,
    /// unless turned off with [`DataTable::fixed_cols_border`].
    fn render_fixed_cols_border(&self, side: ColumnFixed, cx: &App) -> Option<Div> {
        self.options.fixed_cols_border.then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w_0()
                .flex_shrink_0()
                .border_color(cx.theme().border)
                .map(|this| match side {
                    ColumnFixed::Left => this.right_0().border_r_1(),
                    ColumnFixed::Right => this.left_0().border_l_1(),
                })
        })
    }

    /// The radius of the header's outer top corners.
    ///
    /// A bordered table has rounded corners, but GPUI clips content to a
    /// rectangle, so every header part that paints the head background at a
    /// top corner rounds that corner itself. The radius is the border's, less
    /// the border width, so the background meets the inside of the border.
    fn header_corner_radius(&self, cx: &App) -> Option<Pixels> {
        self.options
            .bordered
            .then(|| (cx.theme().radius - px(1.)).max(px(0.)))
    }

    /// Render the row header cell (when cell_selectable is enabled)
    fn render_row_header_cell(
        &self,
        row_ix: usize,
        is_head: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(("row-header", row_ix))
            .w_3()
            .h_full()
            .border_r_1()
            .border_color(cx.theme().table_row_border)
            .bg(cx.theme().tokens.table_head)
            .flex_shrink_0()
            .table_cell_size(self.options.size)
            .when(is_head, |this| {
                // The row header cell is the leftmost part of the header.
                this.when_some(self.header_corner_radius(cx), |this, radius| {
                    this.rounded_tl(radius)
                })
            })
            .when(!is_head, |this| {
                this.when(self.row_selectable, |this| {
                    this.on_click(cx.listener(move |table, e: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        table.click_row(e, row_ix, cx);
                    }))
                })
            })
    }

    fn render_sort_icon(
        &self,
        col_ix: usize,
        col_group: &ColGroup,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.sortable {
            return None;
        }

        let Some(sort) = col_group.column.sort else {
            return None;
        };

        let (sort, priority) = if let Some(columns) = &self.sort_columns {
            columns
                .iter()
                .enumerate()
                .find(|(_, (key, _))| key == &col_group.column.key)
                .map_or((ColumnSort::Default, None), |(index, (_, sort))| {
                    (*sort, Some(index + 1))
                })
        } else {
            (sort, None)
        };
        let label = match priority {
            Some(priority) => t!(
                "Table.SortPriority",
                column = col_group.column.name,
                priority = priority
            )
            .to_string(),
            None => t!("Table.SortBy", column = col_group.column.name).to_string(),
        };

        let (icon, is_on) = match sort {
            ColumnSort::Ascending => (IconName::SortAscending, true),
            ColumnSort::Descending => (IconName::SortDescending, true),
            ColumnSort::Default => (IconName::ChevronsUpDown, false),
        };

        Some(
            div()
                .id(("icon-sort", col_ix))
                .test_support()
                .role(gpui::Role::Button)
                .aria_label(label)
                .when(self.sort_columns.is_some(), |this| {
                    let focus_color = cx.theme().tokens.secondary_active;
                    this.focusable()
                        .tab_index(0)
                        .focus_visible(move |style| style.bg(focus_color).opacity(1.))
                        .on_key_down(crate::actions::claim_enter)
                        .on_key_down(cx.listener(move |table, event: &KeyDownEvent, window, cx| {
                            let key = &event.keystroke;
                            if key.key == "enter" && key.modifiers.shift && !event.is_held {
                                table.perform_sort(col_ix, true, window, cx);
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                        }))
                })
                .p(px(2.))
                .rounded(cx.theme().radius / 2.)
                .map(|this| match is_on {
                    true => this,
                    false => this.opacity(0.5),
                })
                .hover(|this| this.bg(cx.theme().tokens.secondary).opacity(7.))
                .active(|this| this.bg(cx.theme().tokens.secondary_active).opacity(1.))
                .on_click(cx.listener(move |table, event: &ClickEvent, window, cx| {
                    table.perform_sort(col_ix, event.modifiers().shift, window, cx);
                }))
                .child(
                    Icon::new(icon)
                        .size_3()
                        .text_color(cx.theme().secondary_foreground),
                )
                .when_some(priority, |this, priority| {
                    this.flex()
                        .items_center()
                        .child(div().text_xs().child(priority.to_string()))
                }),
        )
    }

    /// Render the column header.
    /// The children must be one by one items.
    /// Because the horizontal scroll handle will use the child_item_bounds to
    /// calculate the item position for itself's `scroll_to_item` method.
    fn render_th(
        &mut self,
        col_ix: usize,
        is_fill: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let entity_id = cx.entity_id();
        let col_group = self.col_groups.get(col_ix).expect("BUG: invalid col index");

        let movable = self.col_movable && col_group.column.movable;
        let paddings = col_group.column.paddings;
        let name = col_group.column.name.clone();
        let min_width = col_group.column.min_width;

        h_flex()
            .h_full()
            // The width is what the column adds to the header's content width.
            // Without it that is the width of the title, which would hold the
            // column wider than its `min_width`.
            .when(is_fill, |this| this.flex_1().w(min_width).min_w(min_width))
            .when_some(self.delegate.th_bg(col_ix, cx), |header, background| {
                header.bg(background)
            })
            .child(
                self.render_cell(None, col_ix, window, cx)
                    .when(is_fill, |this| this.w_auto().flex_1().min_w_0())
                    // A header given its own height may be shorter than a
                    // row, with no room for a row's padding above and below
                    // the name, so the name centres in it instead. A column's
                    // own paddings still apply.
                    .when(
                        self.options.header_row_height.is_some() && paddings.is_none(),
                        |this| this.py_0(),
                    )
                    .id(("col-header", col_ix))
                    .role(gpui::Role::ColumnHeader)
                    .aria_label(name.clone())
                    .aria_column_index(col_ix)
                    .test_support()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.on_col_head_click(col_ix, window, cx);
                    }))
                    .child(
                        h_flex()
                            .size_full()
                            .justify_between()
                            .items_center()
                            .child(self.delegate.render_th(col_ix, window, cx))
                            .when_some(paddings, |this, paddings| {
                                // Leave right space for the sort icon, if this column have custom padding
                                let offset_pr =
                                    self.options.size.table_cell_padding().right - paddings.right;
                                this.pr(offset_pr.max(px(0.)))
                            })
                            .children(self.render_sort_icon(col_ix, &col_group, window, cx)),
                    )
                    .when(movable, |this| {
                        this.on_drag(
                            DragColumn {
                                entity_id,
                                key: col_group.column.key.clone(),
                                col_ix,
                                name,
                                width: col_group.width,
                            },
                            |drag, _, _, cx| {
                                cx.stop_propagation();
                                cx.new(|_| drag.clone())
                            },
                        )
                    })
                    .map(|this| {
                        // Draw the insertion indicator on the left edge of the gap
                        // column, or on the right edge of the last column for the
                        // trailing gap. Use an absolutely positioned overlay instead
                        // of a border, to avoid shifting the cell content.
                        let last_gap = col_ix + 1 == self.col_groups.len();
                        match self.col_drag_gap {
                            Some(gap)
                                if cx.has_active_drag()
                                    && (gap == col_ix || (last_gap && gap == col_ix + 1)) =>
                            {
                                let right_side = gap == col_ix + 1;
                                this.relative().child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .w(px(2.))
                                        .map(|d| if right_side { d.right_0() } else { d.left_0() })
                                        .bg(cx.theme().drag_border),
                                )
                            }
                            _ => this,
                        }
                    }),
            )
            // resize handle cell right side
            .child(self.render_resize_handle(col_ix, window, cx))
            // resize handle cell left side
            .child(self.render_leading_resize_handle(col_ix, window, cx))
            // to save the bounds of this col.
            .on_prepaint({
                let view = cx.entity();
                move |bounds, _, cx| {
                    view.update(cx, |r, cx| {
                        let Some(col) = r.col_groups.get_mut(col_ix) else {
                            return;
                        };
                        col.bounds = bounds;
                        if !is_fill || (col.width - bounds.size.width).abs() <= px(0.01) {
                            return;
                        }
                        // The body rows prepaint after the header, so they
                        // draw at this width in the same frame.
                        col.width = bounds.size.width;
                        r.rebuild_col_origins();
                        r.update_header_layout(cx);
                    });
                }
            })
    }

    /// Compute the visible non-fixed leaf-column range for header rendering.
    ///
    /// Returns `(visible_range, left_spacer_width)` where:
    /// - `visible_range` is the column-index range that should be rendered.
    /// - `left_spacer_width` is the total width of the off-screen left columns,
    ///   used as a spacer div to keep visible columns at the correct position.
    ///
    /// On the first frame `self.bounds` is zero. `fallback_width` (the window
    /// width when rendering) then bounds the range, so the header is painted
    /// without building every column; with no fallback all columns are used.
    fn calculate_visible_leaf_col_range(
        &self,
        scrollable_cols: Range<usize>,
        fallback_width: Option<Pixels>,
    ) -> (Range<usize>, Pixels) {
        let (left_columns_count, total_cols) = (scrollable_cols.start, scrollable_cols.end);

        let available_width = if self.bounds.size.width == px(0.) {
            match fallback_width {
                Some(width) if width > px(0.) => width,
                _ => return (scrollable_cols, px(0.)),
            }
        } else {
            let fixed_width = self.fixed_head_cols_bounds.size.width
                + self.fixed_right_head_cols_bounds.size.width;
            (self.bounds.size.width - fixed_width).max(px(0.))
        };
        // The scroll handle offset is negative when scrolled right; negate it
        // to obtain a positive distance from the left edge of the scroll area.
        let scroll_x = (-self.horizontal_scroll_handle.offset().x).max(px(0.));

        // Walk left-to-right through non-fixed columns to find the first one
        // whose right edge enters the viewport. The accumulated width of the
        // skipped columns becomes the left spacer width.
        let mut range_start = left_columns_count;
        let mut left_spacer = px(0.);
        let mut cumulative = px(0.);
        for i in left_columns_count..total_cols {
            let right_edge = cumulative + self.col_groups[i].width;
            if right_edge > scroll_x {
                range_start = i;
                left_spacer = cumulative;
                break;
            }
            cumulative = right_edge;
        }

        // Continue from `range_start` (skipping already-scanned columns) to
        // find the last column still within the viewport. The 200 px overdraw
        // buffer prevents a visible flash when the user scrolls quickly.
        let right_bound = scroll_x + available_width + px(200.);
        let mut range_end = total_cols;
        let mut cumulative = left_spacer; // already summed widths before `range_start`
        for i in range_start..total_cols {
            cumulative += self.col_groups[i].width;
            if cumulative > right_bound {
                range_end = (i + 1).min(total_cols);
                break;
            }
        }

        (range_start..range_end, left_spacer)
    }

    fn render_table_header(
        &mut self,
        scrollable_cols: Range<usize>,
        (visible_col_range, left_spacer): (Range<usize>, Pixels),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let horizontal_scroll_handle = self.horizontal_scroll_handle.clone();

        // Header leaf-column virtualization.
        //
        // `render_th` creates interactive elements with resize-handle listeners.
        // Calling it for every column every frame is O(n) in column count; with
        // 1000+ columns this alone drops FPS below 60 even in release mode.
        //
        // We restrict rendering to the columns currently visible inside the
        // overflow-scroll viewport, surrounding them with inert spacer divs:
        //
        //   [left_spacer] [visible columns…] [right_spacer] [last_empty_col]
        //
        // The spacers preserve the flex container's total content width so that
        // the scrollbar range stays correct.
        let total_cols = self.col_groups.len();
        let left_columns_count = scrollable_cols.start;
        let right_columns_start = scrollable_cols.end;
        // The header can share the width among its fill columns only when it
        // renders all of them.
        let has_fill_cols = self.has_fill_cols(scrollable_cols.clone());
        let renders_all_fill_cols = scrollable_cols
            .clone()
            .all(|ix| !self.col_groups[ix].fill || visible_col_range.contains(&ix));

        let layout_len = self.header_layout.len();
        let header_row_height = self.header_row_height();

        // Reset fixed head columns bounds, if no fixed columns are present
        if left_columns_count == 0 {
            self.fixed_head_cols_bounds = Bounds::default();
        }
        if right_columns_start == total_cols {
            self.fixed_right_head_cols_bounds = Bounds::default();
        }

        let mut header = self.delegate_mut().render_header(window, cx);
        let style = header.style().clone();
        let layout = self.header_layout.clone();

        // Which header part sits at each top corner, to round it along with
        // the bordered table (see `header_corner_radius`).
        let corner_radius = self.header_corner_radius(cx);
        let has_row_header = self.cell_selectable && self.row_header;
        let head_cols_at_left = !has_row_header && left_columns_count == 0;
        let head_cols_at_right = right_columns_start == total_cols;

        header
            // One header row holds every column header, including the pinned
            // ones, which are laid out in a separate container.
            .role(gpui::Role::Row)
            .aria_row_index(0)
            .h_flex()
            .w_full()
            .flex_shrink_0()
            .bg(cx.theme().tokens.table_head)
            .text_color(cx.theme().table_head_foreground)
            .when_some(corner_radius, |this, radius| {
                this.rounded_tl(radius).rounded_tr(radius)
            })
            .refine_style(&style)
            .on_drag_move(cx.listener(|table, e: &DragMoveEvent<DragColumn>, _, cx| {
                let drag = e.drag(cx);
                let (drag_entity_id, drag_col_ix) = (drag.entity_id, drag.col_ix);

                let gap =
                    if drag_entity_id == cx.entity_id() && e.bounds.contains(&e.event.position) {
                        table.drag_gap_at(e.event.position.x, drag_col_ix)
                    } else {
                        None
                    };

                if table.col_drag_gap != gap {
                    table.col_drag_gap = gap;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|table, drag: &DragColumn, window, cx| {
                if drag.entity_id != cx.entity_id() {
                    return;
                }

                // Insert the dragged column into the indicated gap.
                let Some(gap) = table.col_drag_gap.take() else {
                    return;
                };
                let to_ix = if drag.col_ix < gap { gap - 1 } else { gap };
                // The column, or the place for it, may have gone away meanwhile.
                if table.column_group(drag.col_ix, &drag.key).is_some()
                    && to_ix < table.col_groups.len()
                {
                    table.move_column(drag.col_ix, to_ix, window, cx);
                }
            }))
            .when(has_row_header, |this| {
                this.child(self.render_row_header_cell(0, true, cx))
            })
            .when(left_columns_count > 0, |this| {
                this.child(self.render_fixed_head_cols(
                    0..left_columns_count,
                    ColumnFixed::Left,
                    window,
                    cx,
                ))
            })
            .child(
                // Columns
                h_flex()
                    .id("table-head")
                    .size_full()
                    .overflow_scroll()
                    .relative()
                    .track_scroll(&horizontal_scroll_handle)
                    .bg(cx.theme().tokens.table_head)
                    .when_some(corner_radius, |this, radius| {
                        this.when(head_cols_at_left, |this| this.rounded_tl(radius))
                            .when(head_cols_at_right, |this| this.rounded_tr(radius))
                    })
                    .child(v_flex().min_w_full().flex_shrink_0().children(
                        layout.iter().enumerate().map(|(row_ix, row_cells)| {
                            let is_leaf_row = row_ix + 1 == layout_len;
                            h_flex()
                                .min_w_full()
                                // The group cells are as wide as the columns were in the
                                // last frame. Keep them from holding the header at that
                                // width, or fill columns could not shrink.
                                .when(!is_leaf_row && has_fill_cols, |this| this.w_0())
                                .h(header_row_height)
                                .border_b_1()
                                .border_color(cx.theme().border)
                                .map(|this| {
                                    if is_leaf_row {
                                        // Leaf row: apply the spacer virtualization pattern.
                                        // Only columns in `visible_range` are rendered; the two
                                        // spacer divs preserve the container's total content width
                                        // so the scrollbar range stays correct.
                                        this.when(left_spacer > px(0.), |r| {
                                            r.child(div().w(left_spacer).h_full().flex_shrink_0())
                                        })
                                        .children(row_cells.iter().filter_map(|cell| {
                                            if cell.is_leaf {
                                                let ix = cell.leaf_col_ix?;
                                                if !visible_col_range.contains(&ix) {
                                                    return None;
                                                }
                                                let is_fill = renders_all_fill_cols
                                                    && self.col_groups[ix].fill;
                                                Some(
                                                    self.render_th(ix, is_fill, window, cx)
                                                        .into_any_element(),
                                                )
                                            } else {
                                                None
                                            }
                                        }))
                                        .when(visible_col_range.end < right_columns_start, |r| {
                                            let right_spacer = self.col_origins
                                                [right_columns_start]
                                                - self.col_origins[visible_col_range.end];
                                            r.child(div().w(right_spacer).h_full().flex_shrink_0())
                                        })
                                        .when(
                                            !has_fill_cols,
                                            |r| {
                                                r.child(
                                                    self.delegate.render_last_empty_col(window, cx),
                                                )
                                            },
                                        )
                                    } else {
                                        // Group header rows have far fewer cells (one per group),
                                        // so the cost of rendering all of them is negligible.
                                        this.children(self.render_group_row(
                                            &row_cells,
                                            scrollable_cols.clone(),
                                            window,
                                            cx,
                                        ))
                                        .when(
                                            !has_fill_cols,
                                            |r| {
                                                r.child(
                                                    self.delegate.render_last_empty_col(window, cx),
                                                )
                                            },
                                        )
                                    }
                                })
                        }),
                    )),
            )
            .when(right_columns_start < total_cols, |this| {
                this.child(self.render_fixed_head_cols(
                    right_columns_start..total_cols,
                    ColumnFixed::Right,
                    window,
                    cx,
                ))
            })
    }

    /// Render a group header row's cells for the part of the header in `cols`.
    ///
    /// A group can span across a fixed-column boundary, while each header
    /// section lays out only its own columns. The group is therefore drawn as
    /// one segment per section: the segment is as wide as the columns the
    /// group covers there, and the delegate's cell keeps its full group width
    /// but is shifted left by the part before the section and clipped. The
    /// group border and its centered label then continue across the boundary
    /// instead of repeating or pushing the section wider than its columns.
    fn render_group_row(
        &mut self,
        row_cells: &[HeaderCell],
        cols: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = Vec::new();
        for cell in row_cells.iter().filter(|cell| !cell.is_leaf) {
            let start = cell.start_leaf_col_ix.max(cols.start);
            let end = (cell.start_leaf_col_ix + cell.col_span).min(cols.end);
            if start >= end {
                continue;
            }
            let width = self.cols_width(start..end);
            // How much of the group lies left of this section, the amount the
            // delegate's cell is shifted out of view.
            let before = self.cols_width(cell.start_leaf_col_ix..start);
            let th = self.delegate_mut().render_group_th(
                &cell.label,
                cell.col_span,
                cell.width,
                window,
                cx,
            );
            items.push(
                div()
                    .w(width)
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(div().ml(-before).h_full().flex_shrink_0().child(th))
                    .into_any_element(),
            );
        }
        items
    }

    /// The total width of the columns in `cols`.
    fn cols_width(&self, cols: Range<usize>) -> Pixels {
        self.col_groups[cols].iter().map(|group| group.width).sum()
    }

    /// Render the header cells of the fixed columns `cols` pinned to `side`.
    ///
    /// Leaf cells are rendered for the columns in `cols`; group cells are
    /// rendered as the clipped segments of each group that fall inside it,
    /// see [`Self::render_group_row`].
    fn render_fixed_head_cols(
        &mut self,
        cols: Range<usize>,
        side: ColumnFixed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity();
        let header_row_height = self.header_row_height();
        let layout = self.header_layout.clone();
        // The left columns are the leftmost part of the header unless the
        // row header cell comes before them; the right ones are always the
        // rightmost.
        let corner_radius = self.header_corner_radius(cx);
        let at_left_corner =
            side == ColumnFixed::Left && !(self.cell_selectable && self.row_header);
        let at_right_corner = side == ColumnFixed::Right;

        h_flex()
            .relative()
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().tokens.table_head)
            .when_some(corner_radius, |this, radius| {
                this.when(at_left_corner, |this| this.rounded_tl(radius))
                    .when(at_right_corner, |this| this.rounded_tr(radius))
            })
            .child(
                v_flex()
                    .min_w_full()
                    .flex_shrink_0()
                    .children(layout.iter().map(|row_cells| {
                        h_flex()
                            .min_w_full()
                            .h(header_row_height)
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .children(row_cells.iter().filter_map(|cell| {
                                if !cell.is_leaf || !cols.contains(&cell.start_leaf_col_ix) {
                                    return None;
                                }
                                let ix = cell.leaf_col_ix?;
                                Some(self.render_th(ix, false, window, cx).into_any_element())
                            }))
                            .children(self.render_group_row(row_cells, cols.clone(), window, cx))
                    })),
            )
            .children(self.render_fixed_cols_border(side, cx))
            .on_prepaint(move |bounds, _, cx| {
                view.update(cx, |table, _| match side {
                    ColumnFixed::Left => table.fixed_head_cols_bounds = bounds,
                    ColumnFixed::Right => table.fixed_right_head_cols_bounds = bounds,
                })
            })
    }

    /// The visible scrollable body columns for the frame being prepainted,
    /// computed by the first body row that asks and shared by the rest.
    ///
    /// Rows ask from their prepaint rather than from the `uniform_list`
    /// callback: `uniform_list` also runs that callback to measure an item,
    /// once during request layout (before `table-head` has prepainted this
    /// frame, so its bounds are a frame old) and once more during prepaint,
    /// and a measured item is laid out but never prepainted. Working here
    /// keeps those measurements free of side effects — scroll clamping,
    /// pending `scroll_to_col`, and `visible_columns_changed` — and runs it
    /// once per frame, after `table-head` has prepainted.
    fn visible_body_cols(
        &mut self,
        scrollable_cols: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VisibleBodyCols {
        if let Some(visible_cols) = &self.visible_body_cols {
            return visible_cols.clone();
        }

        let visible_cols = self.prepare_visible_body_cols(scrollable_cols, window, cx);
        self.visible_body_cols = Some(visible_cols.clone());
        visible_cols
    }

    /// Compute the visible scrollable columns and horizontal positioning for
    /// all visible body rows.
    ///
    /// The viewport is `table-head`'s scroll viewport, which assumes body rows
    /// lay out the same fixed columns as the header. It is wider than a row's
    /// scrollable area by the `render_last_empty_col` clearance, which only
    /// adds overdraw.
    fn prepare_visible_body_cols(
        &mut self,
        scrollable_cols: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VisibleBodyCols {
        let head_width = self.horizontal_scroll_handle.bounds().size.width;
        let viewport_width = if head_width > px(0.) {
            head_width
        } else {
            let fixed_width = self.fixed_head_cols_bounds.size.width
                + self.fixed_right_head_cols_bounds.size.width;
            (self.bounds.size.width - fixed_width).max(px(0.))
        };

        if viewport_width <= px(0.) {
            if scrollable_cols.is_empty() {
                self.update_visible_range_if_need(0..0, 0..0, Axis::Horizontal, window, cx);
            }
            return VisibleBodyCols {
                visible: scrollable_cols.start..scrollable_cols.start,
                scrollable: scrollable_cols,
                scroll_offset_x: px(0.),
            };
        }

        if let Some(pending_col_ix) = self.pending_scroll_to_col.take() {
            if let Some(offset_x) = self.horizontal_offset_for_col_in(
                pending_col_ix,
                scrollable_cols.clone(),
                viewport_width,
            ) {
                let mut offset = self.horizontal_scroll_handle.offset();
                if offset.x != offset_x {
                    offset.x = offset_x;
                    self.horizontal_scroll_handle.set_offset(offset);
                    // `table-head` already prepainted at the old offset on this
                    // frame; notify so the header syncs on the next frame.
                    cx.notify();
                }
            }
        }

        let base_origin = self
            .col_origins
            .get(scrollable_cols.start)
            .copied()
            .unwrap_or(px(0.));
        let end_origin = self
            .col_origins
            .get(scrollable_cols.end)
            .copied()
            .unwrap_or(base_origin);
        let total_scrollable_width = (end_origin - base_origin).max(px(0.));

        // Clamp horizontal scroll offset when columns shrink or the viewport
        // widens. Respect `table-head`'s `max_offset().x` so we never fight the
        // trailing `render_last_empty_col` clearance when scrolled to the right end.
        let max_scroll_x = self
            .horizontal_scroll_handle
            .max_offset()
            .x
            .max((total_scrollable_width - viewport_width).max(px(0.)));
        let mut offset = self.horizontal_scroll_handle.offset();
        let clamped_x = offset.x.clamp(-max_scroll_x, px(0.));
        if clamped_x != offset.x {
            offset.x = clamped_x;
            self.horizontal_scroll_handle.set_offset(offset);
        }

        let scroll_x = (-offset.x).max(px(0.));
        let visible_rel_range = visible_scrollable_col_range(
            &self.col_origins,
            scrollable_cols.clone(),
            scroll_x,
            viewport_width,
        );

        self.update_visible_range_if_need(
            visible_rel_range.clone(),
            0..scrollable_cols.len(),
            Axis::Horizontal,
            window,
            cx,
        );

        let visible = (scrollable_cols.start + visible_rel_range.start)
            ..(scrollable_cols.start + visible_rel_range.end);

        VisibleBodyCols {
            scrollable: scrollable_cols,
            visible,
            scroll_offset_x: offset.x,
        }
    }

    /// The fill over a selected cell, with a border around the lead and along the
    /// edges of the range.
    fn render_cell_selection(&self, row_ix: usize, col_ix: usize, cx: &App) -> Div {
        let is_lead = self.selected_cell() == Some((row_ix, col_ix));
        let (rows, cols) = self.selected_cells().unwrap_or_default();
        div()
            .absolute()
            .inset_0()
            .bg(cx.theme().tokens.table_active)
            .border_color(cx.theme().table_active_border)
            .when(is_lead || row_ix == rows.start, |this| this.border_t_1())
            .when(is_lead || row_ix + 1 == rows.end, |this| this.border_b_1())
            .when(is_lead || col_ix == cols.start, |this| this.border_l_1())
            .when(is_lead || col_ix + 1 == cols.end, |this| this.border_r_1())
    }

    /// Follows a drag also outside the table.
    fn render_cell_drag_listener(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let table = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event({
                    let table = table.clone();
                    move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase.capture() {
                            // What is in the cell may start a drag of its own with this move.
                            let (table, e) = (table.clone(), e.clone());
                            window.defer(cx, move |window, cx| {
                                table.update(cx, |table, cx| {
                                    table.on_cell_drag_move(&e, window, cx);
                                });
                            });
                        }
                    }
                });
                window.on_mouse_event({
                    let table = table.clone();
                    move |_: &ScrollEvent, phase, window, cx| {
                        if phase.capture() {
                            // After the table has scrolled.
                            let table = table.clone();
                            window.defer(cx, move |window, cx| {
                                table.update(cx, |table, cx| table.on_cell_drag_wheel(window, cx));
                            });
                        }
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() {
                        // The click that the release may be still asks for the drag.
                        let table = table.clone();
                        cx.defer(move |cx| table.update(cx, |table, cx| table.end_cell_drag(cx)));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn render_scrollable_cell(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_cell_selected = self.is_cell_selected(row_ix, col_ix);
        let is_cell_right_clicked = self.right_clicked_cell == Some((row_ix, col_ix));

        self.render_col_wrap(Some(row_ix), col_ix, window, cx)
            .child(
                self.a11y_cell(
                    self.render_cell(Some(row_ix), col_ix, window, cx)
                        .id(table_cell_id(row_ix, col_ix))
                        .test_support(),
                    row_ix,
                    col_ix,
                    window,
                    cx,
                )
                .relative()
                .child(self.measure_render_td(row_ix, col_ix, window, cx))
                .when(is_cell_selected, |this| {
                    this.child(self.render_cell_selection(row_ix, col_ix, cx))
                })
                .when(is_cell_right_clicked && !is_cell_selected, |this| {
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .border_1()
                            .border_color(cx.theme().table_active_border.opacity(0.5)),
                    )
                })
                .when(self.cell_selectable, |this| {
                    this.on_click(cx.listener(move |table, e, window, cx| {
                        cx.stop_propagation();
                        table.on_cell_click(e, row_ix, col_ix, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |table, e, window, cx| {
                            table.on_cell_mouse_down(e, row_ix, col_ix, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |table, e, window, cx| {
                            table.on_cell_right_click(e, row_ix, col_ix, window, cx);
                        }),
                    )
                }),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_table_row(
        &mut self,
        row_ix: usize,
        rows_count: usize,
        scrollable_cols: Range<usize>,
        is_filled: bool,
        has_fill_cols: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_stripe_row = self.options.stripe && row_ix % 2 != 0;
        // Outside row mode no row is selected, so a selected cell or column
        // never highlights its row.
        let is_selected = self.is_row_selected(row_ix, cx);
        // The lead of a multiple selection takes the keyboard focus, selected
        // or not; a single selection is its own lead.
        let is_lead = if self.is_multiple() {
            self.selection_mode.is_row() && self.selected_row == Some(row_ix)
        } else {
            is_selected
        };
        let row_height = self.options.size.table_row_height();
        let is_last_row = row_ix + 1 == rows_count;
        // A striped table's stripe fill draws the rule under an unfilled last row.
        let need_render_border =
            is_selected || !is_last_row || (!self.options.stripe && !is_filled);

        let mut tr = self.delegate.render_tr(row_ix, window, cx);
        let style = tr.style().clone();
        // As with cell labels, only build the name when it can be read.
        let label = if window.is_a11y_active() || cfg!(feature = "test-support") {
            self.delegate.row_label(row_ix, cx)
        } else {
            None
        };

        tr.test_support()
            .role(gpui::Role::Row)
            // Row 0 is the header row.
            .aria_row_index(row_ix + 1)
            .when_some(label, |this, label| this.aria_label(label))
            .aria_selected(is_selected)
            // While the table has focus, the selected row (the lead of a
            // multiple selection) is the focused node for assistive
            // technology.
            .when(is_lead && self.focus_handle.is_focused(window), |this| {
                this.aria_active_descendant()
            })
            .h_flex()
            .w_full()
            .h(row_height)
            .when(need_render_border, |this| {
                this.border_b_1().border_color(cx.theme().table_row_border)
            })
            .when(is_stripe_row, |this| this.bg(cx.theme().tokens.table_even))
            .refine_style(&style)
            .hover(|this| {
                if is_selected || self.right_clicked_row == Some(row_ix) {
                    this
                } else {
                    this.bg(cx.theme().tokens.table_hover)
                }
            })
            .when(self.cell_selectable && self.row_header, |this| {
                this.child(self.render_row_header_cell(row_ix, false, cx))
            })
            .when(scrollable_cols.start > 0, |this| {
                this.child(self.render_fixed_cells(
                    row_ix,
                    0..scrollable_cols.start,
                    ColumnFixed::Left,
                    window,
                    cx,
                ))
            })
            .child(
                h_flex()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .relative()
                    .child(TableRowCells {
                        view: cx.entity(),
                        row_ix,
                        scrollable_cols: scrollable_cols.clone(),
                    })
                    .when(!has_fill_cols, |this| {
                        this.child(self.delegate.render_last_empty_col(window, cx))
                    }),
            )
            .when(scrollable_cols.end < self.col_groups.len(), |this| {
                this.child(self.render_fixed_cells(
                    row_ix,
                    scrollable_cols.end..self.col_groups.len(),
                    ColumnFixed::Right,
                    window,
                    cx,
                ))
            })
            // Row selected style
            .when(is_selected, |this| {
                let bg = if cx.theme().list.active_highlight {
                    cx.theme().tokens.table_active
                } else {
                    cx.theme().tokens.accent
                };
                this.bg(bg)
            })
            // The lead of a multiple selection, outlined while the table
            // has focus unless it is the only selected row.
            .when(
                self.is_multiple()
                    && is_lead
                    && self.right_clicked_row != Some(row_ix)
                    && !(is_selected
                        && self
                            .selection
                            .selected_count(&TableRows::new(&self.delegate, cx))
                            == 1)
                    && self.focus_handle.is_focused(window),
                |this| {
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .border_1()
                            .border_color(cx.theme().ring),
                    )
                },
            )
            // Row right click row style
            .when(self.right_clicked_row == Some(row_ix), |this| {
                this.border_color(gpui::transparent_white()).child(
                    div()
                        .top(if row_ix == 0 { px(0.) } else { px(-1.) })
                        .left(px(0.))
                        .right(px(0.))
                        .bottom(px(-1.))
                        .absolute()
                        .border_1()
                        .border_color(cx.theme().selection),
                )
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e, window, cx| {
                    this.on_row_right_click(e, Some(row_ix), window, cx);
                }),
            )
            .on_click(cx.listener(move |this, e, window, cx| {
                this.on_row_left_click(e, row_ix, window, cx);
            }))
            .into_any_element()
    }

    /// Render the body cells of the fixed columns `cols` pinned to `side`.
    fn render_fixed_cells(
        &mut self,
        row_ix: usize,
        cols: Range<usize>,
        side: ColumnFixed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items: Vec<_> = cols
            .map(|col_ix| {
                let is_cell_selected = self.is_cell_selected(row_ix, col_ix);
                let is_cell_right_clicked = self.right_clicked_cell == Some((row_ix, col_ix));

                self.render_col_wrap(Some(row_ix), col_ix, window, cx)
                    .child(
                        self.a11y_cell(
                            self.render_cell(Some(row_ix), col_ix, window, cx)
                                .id(table_cell_id(row_ix, col_ix))
                                .test_support(),
                            row_ix,
                            col_ix,
                            window,
                            cx,
                        )
                        .relative()
                        .child(self.measure_render_td(row_ix, col_ix, window, cx))
                        .when(is_cell_selected, |this| {
                            this.child(self.render_cell_selection(row_ix, col_ix, cx))
                        })
                        .when(is_cell_right_clicked && !is_cell_selected, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .border_1()
                                    .border_color(cx.theme().table_active_border.opacity(0.5)),
                            )
                        })
                        .when(self.cell_selectable, |this| {
                            this.on_click(cx.listener(move |table, e, window, cx| {
                                table.on_cell_click(e, row_ix, col_ix, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |table, e, window, cx| {
                                    table.on_cell_mouse_down(e, row_ix, col_ix, window, cx);
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |table, e, window, cx| {
                                    table.on_cell_right_click(e, row_ix, col_ix, window, cx);
                                }),
                            )
                        }),
                    )
            })
            .collect();

        h_flex()
            .relative()
            .h_full()
            .flex_shrink_0()
            .children(items)
            .children(self.render_fixed_cols_border(side, cx))
    }

    #[inline]
    fn measure_render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !crate::measure_enable() {
            return self
                .delegate
                .render_td(row_ix, col_ix, window, cx)
                .into_any_element();
        }

        let start = std::time::Instant::now();
        let el = self.delegate.render_td(row_ix, col_ix, window, cx);
        self._measure.push(start.elapsed());
        el.into_any_element()
    }

    fn measure(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        if !crate::measure_enable() {
            return;
        }

        // Print avg measure time of each td
        if self._measure.len() > 0 {
            let total = self
                ._measure
                .iter()
                .fold(Duration::default(), |acc, d| acc + *d);
            let avg = total / self._measure.len() as u32;
            eprintln!(
                "last render {} cells total: {:?}, avg: {:?}",
                self._measure.len(),
                total,
                avg,
            );
        }
        self._measure.clear();
    }

    fn render_vertical_scrollbar(&mut self, frozen_height: Pixels) -> Option<impl IntoElement> {
        Some(
            div()
                .absolute()
                .top(self.header_band_height() + frozen_height)
                .right_0()
                .bottom_0()
                .w(Scrollbar::width())
                .child(
                    Scrollbar::vertical(&self.vertical_scroll_handle)
                        .viewport_from_layout()
                        .when_some(self.options.scrollbar_mode, |this, mode| this.mode(mode))
                        .max_fps(60),
                ),
        )
    }

    fn render_horizontal_scrollbar(
        &mut self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .left(self.fixed_head_cols_bounds.size.width)
            .right(self.fixed_right_head_cols_bounds.size.width)
            .bottom_0()
            .h(Scrollbar::width())
            .child(
                Scrollbar::horizontal(&self.horizontal_scroll_handle)
                    .viewport_from_layout()
                    .when_some(self.options.scrollbar_mode, |this, mode| this.mode(mode)),
            )
    }
}

impl<D> Focusable for TableState<D>
where
    D: TableDelegate,
{
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl<D> EventEmitter<TableEvent> for TableState<D> where D: TableDelegate {}

impl<D> Render for TableState<D>
where
    D: TableDelegate,
{
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.measure(window, cx);

        let scrollable_cols = self.scrollable_cols();
        let rows_count = self.delegate.rows_count(cx);
        let loading = self.delegate.loading(cx);
        if self.is_multiple() && rows_count != self.selection_rows_count {
            self.selection_rows_count = rows_count;
            let cells_changed = self.limit_cells(rows_count);
            if self.selection.invalidate_rows(rows_count) || cells_changed {
                self.selection_events
                    .update(cx, SelectionEvents::emit_change);
            }
            self.sync_lead(cx);
        }

        let row_height = self.options.size.table_row_height();
        let total_height = self
            .vertical_scroll_handle
            .0
            .borrow()
            .base_handle
            .bounds()
            .size
            .height;
        let frozen_rows = self.frozen_row_count_for(rows_count, self.bounds.size.height);
        if self.bounds.size.height > px(0.) {
            if let Some((row, strategy)) = self.pending_scroll_to_row.take() {
                self.scroll_body_to_row(row, strategy, cx);
            }
        }
        let header_cols = self.calculate_visible_leaf_col_range(
            scrollable_cols.clone(),
            Some(window.viewport_size().width),
        );
        let header_has_all_cols = header_cols.0 == scrollable_cols;
        let frozen_height = row_height * frozen_rows as f32;
        let scrollable_rows = rows_count - frozen_rows;
        let actual_height = row_height * scrollable_rows as f32;
        let has_right_click = self.right_clicked_row.is_some() || self.right_clicked_cell.is_some();
        let is_filled = total_height > Pixels::ZERO && total_height <= actual_height;
        let stripe_fill = (self.options.stripe && scrollable_rows > 0).then(|| {
            let last_ix = rows_count - 1;
            StripeFill {
                stripe: cx.theme().tokens.table_even,
                rule: cx.theme().table_row_border,
                first_row: frozen_rows,
                last_row_has_rule: self.is_row_selected(last_ix, cx)
                    || self.right_clicked_row == Some(last_ix),
            }
        });

        let loading_view = if loading {
            Some(
                self.delegate
                    .render_loading(self.options.size, window, cx)
                    .into_any_element(),
            )
        } else {
            None
        };

        if scrollable_rows == 0 {
            self.update_visible_range_if_need(
                frozen_rows..frozen_rows,
                frozen_rows..frozen_rows,
                Axis::Vertical,
                window,
                cx,
            );
            if frozen_rows > 0 {
                self.load_more_if_need(rows_count, frozen_rows, window, cx);
            }
        }
        let empty_view = if rows_count == 0 {
            Some(
                div()
                    .size_full()
                    .child(self.delegate.render_empty(window, cx))
                    .into_any_element(),
            )
        } else {
            None
        };

        let inner_table = v_flex()
            .id("table-inner")
            .test_support()
            .size_full()
            .overflow_hidden()
            .child(self.render_table_header(scrollable_cols.clone(), header_cols, window, cx))
            .when(frozen_rows > 0, |this| {
                // Both bands use the same horizontal visibility calculation.
                this.on_prepaint({
                    let state = cx.entity();
                    move |_, _, cx| state.update(cx, |state, _| state.visible_body_cols = None)
                })
            })
            .when(frozen_rows > 0, |this| {
                let has_fill_cols = self.has_fill_cols(scrollable_cols.clone());
                this.child(
                    v_flex()
                        .id("table-frozen-rows")
                        .w_full()
                        .h(frozen_height)
                        .flex_shrink_0()
                        .children((0..frozen_rows).map(|row| {
                            self.render_table_row(
                                row,
                                rows_count,
                                scrollable_cols.clone(),
                                is_filled,
                                has_fill_cols,
                                window,
                                cx,
                            )
                        })),
                )
            })
            // A right-click on the header or below the rows is not on a row:
            // drop the last right-clicked row so the menu is not built for it.
            // Rows set it again on their own mouse down, which runs before
            // this listener's bubble phase.
            .capture_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, _, _| {
                if e.button == MouseButton::Right {
                    this.right_clicked_row = None;
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    if this.right_clicked_row.is_none() && this.right_clicked_cell.is_none() {
                        this.on_row_right_click(e, None, window, cx);
                        cx.notify();
                    }
                }),
            )
            .context_menu({
                let view = cx.entity();
                move |this, window: &mut Window, cx: &mut Context<PopupMenu>| {
                    // The keyboard's request is for the menu being built now, and wins over an older right click.
                    let row_ix = view.update(cx, |table, _| {
                        table.row_menu_row.take().or(table.right_clicked_row)
                    });
                    if let Some(row_ix) = row_ix {
                        view.update(cx, |menu, cx| {
                            menu.delegate_mut().context_menu(row_ix, this, window, cx)
                        })
                    } else {
                        this
                    }
                }
            })
            .map(|this| {
                self.row_menu = this.keyboard_trigger();
                if rows_count == 0 {
                    this.children(empty_view)
                } else if scrollable_rows > 0 {
                    this.child(
                        h_flex()
                            .id("table-body")
                            .flex_grow_1()
                            .min_h_0()
                            .size_full()
                            .child(
                                uniform_list(
                                    "table-uniform-list",
                                    scrollable_rows,
                                    cx.processor(
                                        move |table, visible_range: Range<usize>, window, cx| {
                                            if frozen_rows == 0 {
                                                table.visible_body_cols = None;
                                            }
                                            let visible_range = (visible_range.start + frozen_rows)
                                                ..(visible_range.end + frozen_rows);
                                            table.load_more_if_need(
                                                rows_count,
                                                visible_range.end,
                                                window,
                                                cx,
                                            );
                                            table.update_visible_range_if_need(
                                                visible_range.clone(),
                                                frozen_rows..rows_count,
                                                Axis::Vertical,
                                                window,
                                                cx,
                                            );

                                            let mut items = Vec::with_capacity(
                                                visible_range
                                                    .end
                                                    .saturating_sub(visible_range.start),
                                            );

                                            let has_fill_cols =
                                                table.has_fill_cols(scrollable_cols.clone());
                                            visible_range.for_each(|row_ix| {
                                                items.push(table.render_table_row(
                                                    row_ix,
                                                    rows_count,
                                                    scrollable_cols.clone(),
                                                    is_filled,
                                                    has_fill_cols,
                                                    window,
                                                    cx,
                                                ));
                                            });

                                            items
                                        },
                                    ),
                                )
                                .flex_grow_1()
                                .size_full()
                                .with_sizing_behavior(ListSizingBehavior::Auto)
                                .track_scroll(&self.vertical_scroll_handle)
                                .map(|rows| match stripe_fill {
                                    Some(fill) => rows.with_decoration(fill),
                                    None => rows,
                                })
                                .map(|rows| {
                                    gpui_base::ScrollBounce::new(
                                        "table-scroll-bounce",
                                        &self.vertical_scroll_handle,
                                        rows,
                                    )
                                    .when_some(self.options.scroll_bounce, |bounce, on| {
                                        bounce.enabled(on)
                                    })
                                })
                                .into_any_element(),
                            ),
                    )
                } else {
                    this
                }
            });

        div()
            .size_full()
            // Before what scrolls, which keeps the wheel events it takes.
            .when(self.cell_drag.is_some(), |this| {
                this.child(self.render_cell_drag_listener(cx))
            })
            .children(loading_view)
            .when(!loading, |this| {
                this.child(inner_table)
                    .child(ScrollableMask::new(
                        Axis::Horizontal,
                        &self.horizontal_scroll_handle,
                    ))
                    // Keep vertical wheel scrolling from leaking into an
                    // ancestor scroller. Without scrollable data, don't use
                    // a potentially stale offset from the previous layout.
                    .when(scrollable_rows > 0, |this| {
                        this.child(ScrollableMask::new(
                            Axis::Vertical,
                            &self.vertical_scroll_handle.0.borrow().base_handle,
                        ))
                    })
                    .when(has_right_click, |this| {
                        this.on_mouse_down_out(cx.listener(|this, e, window, cx| {
                            this.on_row_right_click(e, None, window, cx);
                            cx.notify();
                        }))
                    })
            })
            .on_prepaint({
                let state = cx.entity();
                move |bounds, window, cx| {
                    let entity_id = state.entity_id();
                    let header_is_stale = state.update(cx, |state, cx| {
                        state.bounds = bounds;
                        let pending =
                            state.pending_scroll_to_row.is_some() && bounds.size.height > px(0.);
                        if pending
                            || state.frozen_row_count_for(rows_count, bounds.size.height)
                                != frozen_rows
                        {
                            cx.notify();
                        }
                        if state.fill_viewport_width
                            == state.horizontal_scroll_handle.bounds().size.width
                        {
                            return false;
                        }
                        // The header was built for the old widths: its group
                        // cells keep them, and it may lack columns that a
                        // narrower fill column brings into view.
                        state.apply_fill_columns(cx)
                            || (state.has_fill_cols(state.scrollable_cols())
                                && (state.header_layout.len() > 1 || !header_has_all_cols))
                    });
                    // Only a new viewport width gets here. The widths alone
                    // differ in every frame of a table refreshed on every
                    // render, since layout rounds them to device pixels.
                    if header_is_stale {
                        window.on_next_frame(move |_, cx| cx.notify(entity_id));
                    }
                }
            })
            .when(!window.is_inspector_picking(cx), |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .size_full()
                        .when(self.options.scrollbar_visible.bottom, |this| {
                            this.child(self.render_horizontal_scrollbar(window, cx))
                        })
                        .when(
                            self.options.scrollbar_visible.right && scrollable_rows > 0,
                            |this| this.children(self.render_vertical_scrollbar(frozen_height)),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AnyView, App, Entity, StyleRefinement, TestAppContext};

    use super::*;

    #[gpui::test]
    fn th_bg_paints_the_full_header_cell(cx: &mut TestAppContext) {
        use gpui::{Background, rgb};

        struct HeaderBackgrounds;

        impl TableDelegate for HeaderBackgrounds {
            fn columns_count(&self, _: &App) -> usize {
                3
            }

            fn rows_count(&self, _: &App) -> usize {
                1
            }

            fn column(&self, index: usize, _: &App) -> Column {
                let column = Column::new(format!("column-{index}"), format!("Column {index}"))
                    .width(px(110.))
                    .sortable();
                if index == 0 {
                    column.fixed_left()
                } else {
                    column
                }
            }

            fn th_bg(&self, index: usize, _: &App) -> Option<Background> {
                match index {
                    0 => Some(rgb(0x224466).into()),
                    1 => Some(rgb(0x663322).into()),
                    _ => None,
                }
            }

            fn render_td(
                &mut self,
                _: usize,
                _: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                div()
            }
        }

        struct HeaderTable(Entity<TableState<HeaderBackgrounds>>);

        impl Render for HeaderTable {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                // A bordered table rounds the scrolling header, and GPUI Fast
                // paints a rounded clip's content into a clip group that
                // `painted_quads` does not list.
                div()
                    .w(px(380.))
                    .h(px(140.))
                    .child(DataTable::new(&self.0).bordered(false))
            }
        }

        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            HeaderTable(cx.new(|cx| TableState::new(HeaderBackgrounds, window, cx)))
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let table = view.read(cx).0.read(cx);
            for index in 0..2 {
                let color = table.delegate.th_bg(index, cx).unwrap();
                let bounds = table.col_groups[index].bounds.scale(window.scale_factor());
                let fills: Vec<_> = window
                    .painted_quads()
                    .iter()
                    .filter(|quad| quad.background == color)
                    .map(|quad| quad.bounds)
                    .collect();
                assert_eq!(fills, [bounds], "full background of column {index}");
            }
        });
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn shift_sort_keeps_priority_after_columns_move(cx: &mut TestAppContext) {
        use gpui::Modifiers;

        struct SortDelegate {
            keys: Vec<&'static str>,
            order: Vec<(SharedString, ColumnSort)>,
        }

        impl TableDelegate for SortDelegate {
            fn columns_count(&self, _: &App) -> usize {
                self.keys.len()
            }
            fn rows_count(&self, _: &App) -> usize {
                1
            }
            fn column(&self, col: usize, _: &App) -> Column {
                Column::new(self.keys[col], self.keys[col])
                    .width(px(115.))
                    .sortable()
            }
            fn move_column(
                &mut self,
                from: usize,
                to: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) {
                let key = self.keys.remove(from);
                self.keys.insert(to, key);
            }
            fn perform_multi_sort(
                &mut self,
                columns: &[(SharedString, ColumnSort)],
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) {
                self.order = columns.to_vec();
            }
            fn render_td(
                &mut self,
                _: usize,
                _: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                div()
            }
        }

        struct SortTable(Entity<TableState<SortDelegate>>);
        impl Render for SortTable {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(380.)).h(px(180.)).child(DataTable::new(&self.0))
            }
        }

        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            SortTable(cx.new(|cx| {
                let delegate = SortDelegate {
                    keys: vec!["region", "price", "name"],
                    order: Vec::new(),
                };
                TableState::new(delegate, window, cx).multi_sort(true)
            }))
        });
        let table = view.read_with(cx, |view, _| view.0.clone());
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let click_sort = |cx: &mut gpui::VisualTestContext, column: usize, modifiers| {
            let center = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                gpui_base::test_support::find(window, &[], &("icon-sort", column).into())
                    .unwrap()
                    .bounds()
                    .center()
            });
            cx.simulate_click(center, modifiers);
        };

        click_sort(cx, 0, Modifiers::default());
        click_sort(cx, 1, shift);
        use ColumnSort::{Ascending, Descending};
        table.read_with(cx, |table, _| {
            assert_eq!(
                table.delegate.order,
                [("region".into(), Descending), ("price".into(), Descending)],
            );
        });

        cx.update(|window, cx| table.update(cx, |table, cx| table.move_column(1, 0, window, cx)));
        click_sort(cx, 0, shift);
        table.read_with(cx, |table, _| {
            assert_eq!(
                table.delegate.order,
                [("region".into(), Descending), ("price".into(), Ascending)],
            );
        });

        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("shift-enter");
        table.read_with(cx, |table, _| {
            assert_eq!(table.delegate.order, [("region".into(), Descending)]);
        });
        click_sort(cx, 2, Modifiers::default());
        table.read_with(cx, |table, _| {
            assert_eq!(table.delegate.order, [("name".into(), Descending)]);
        });
    }

    gpui::actions!(table_test, [Noop]);

    /// Remembers the row its context menu was last built for.
    #[derive(Default)]
    struct RowMenuDelegate {
        last_row: Option<usize>,
    }

    impl TableDelegate for RowMenuDelegate {
        fn columns_count(&self, _: &App) -> usize {
            2
        }

        fn rows_count(&self, _: &App) -> usize {
            40
        }

        fn column(&self, col_ix: usize, _: &App) -> Column {
            Column::new(format!("c{col_ix}"), format!("Column {col_ix}")).width(px(100.))
        }

        fn context_menu(
            &mut self,
            row_ix: usize,
            menu: PopupMenu,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> PopupMenu {
            self.last_row = Some(row_ix);
            menu.menu("Open", Box::new(Noop))
        }

        fn render_td(
            &mut self,
            _: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div()
        }
    }

    struct RowMenuTable(Entity<TableState<RowMenuDelegate>>);

    impl Render for RowMenuTable {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(300.)).h(px(200.)).child(DataTable::new(&self.0))
        }
    }

    /// Selects `selected`, with `frozen` leading rows frozen, and presses Shift+F10 in the table.
    #[cfg(feature = "test-support")]
    fn keyboard_menu_row(selected: usize, frozen: usize, cx: &mut TestAppContext) -> Option<usize> {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            RowMenuTable(cx.new(|cx| {
                TableState::new(RowMenuDelegate::default(), window, cx).frozen_rows(frozen)
            }))
        });
        let state = view.read_with(cx, |view, _| view.0.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_selected_row(selected, cx);
                state.focus_handle(cx).focus(window, cx);
            })
        });
        draw(cx);
        cx.simulate_keystrokes("shift-f10");
        cx.run_until_parked();
        draw(cx);
        state.read_with(cx, |state, _| state.delegate.last_row)
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn shift_f10_opens_the_menu_of_the_selected_row(cx: &mut TestAppContext) {
        assert_eq!(keyboard_menu_row(1, 0, cx), Some(1));
        // A row out of view scrolls in first.
        assert_eq!(keyboard_menu_row(30, 0, cx), Some(30));
        // A frozen row sits above the list, and the rows below it keep their table index.
        assert_eq!(keyboard_menu_row(0, 1, cx), Some(0));
        assert_eq!(keyboard_menu_row(2, 1, cx), Some(2));
    }

    /// The table keeps its body's trigger for Shift+F10, and the trigger's builder reads the table: neither may keep
    /// the other alive.
    #[gpui::test]
    fn a_closed_window_releases_the_table(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let table = {
            let (view, cx) = cx.add_window_view(|window, cx| {
                RowMenuTable(cx.new(|cx| TableState::new(RowMenuDelegate::default(), window, cx)))
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let table = view.read_with(cx, |view, _| view.0.downgrade());
            drop(view);
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
            table
        };
        assert!(table.upgrade().is_none(), "the table outlived its window");
    }

    struct WidthsDelegate;

    struct BounceDelegate;

    impl TableDelegate for BounceDelegate {
        fn columns_count(&self, _: &App) -> usize {
            1
        }
        fn rows_count(&self, _: &App) -> usize {
            40
        }
        fn column(&self, _: usize, _: &App) -> Column {
            Column::new("value", "Value")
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

    struct BounceTable(Entity<TableState<BounceDelegate>>);

    impl Render for BounceTable {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(240.))
                .h(px(200.))
                .child(DataTable::new(&self.0).scroll_bounce(true))
        }
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn frozen_rows_stay_visible_and_scroll_to_row_takes_table_indices(cx: &mut TestAppContext) {
        use gpui_base::test_support::find;

        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            BounceTable(cx.new(|cx| TableState::new(BounceDelegate, window, cx).frozen_rows(2)))
        });
        let table = view.read_with(cx, |view, _| view.0.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let row = |cx: &mut gpui::VisualTestContext, index: usize| {
            cx.update(|window, _| find(window, &[], &("row", index).into()))
        };
        draw(cx);
        draw(cx);
        let pinned = row(cx, 1).unwrap();
        assert!(pinned.visible());
        assert_eq!(
            table.read_with(cx, |table, cx| table.frozen_row_count(cx)),
            2
        );

        cx.simulate_event(gpui::ScrollEvent {
            position: pinned.bounds().center(),
            delta: gpui::ScrollDelta::Lines(point(0., -3.)),
            ..Default::default()
        });
        draw(cx);
        assert_eq!(row(cx, 1).unwrap().bounds(), pinned.bounds());
        assert!(table.read_with(cx, |table, _| table.visible_range().rows().start) > 2);

        cx.update(|_, cx| table.update(cx, |table, cx| table.scroll_to_row(12, cx)));
        draw(cx);
        assert_eq!(
            table.read_with(cx, |table, _| table.visible_range().rows().start),
            12
        );
        assert!(row(cx, 12).unwrap().visible());
        assert_eq!(row(cx, 1).unwrap().bounds(), pinned.bounds());

        cx.update(|_, cx| table.update(cx, |table, cx| table.set_frozen_rows(100, cx)));
        draw(cx);
        let frozen = table.read_with(cx, |table, cx| table.frozen_row_count(cx));
        assert!(frozen >= 2 && frozen < 40);
        cx.update(|_, cx| table.update(cx, |table, cx| table.scroll_to_row(39, cx)));
        draw(cx);
        assert!(table.read_with(cx, |table, _| table.visible_range().rows().contains(&39)));
    }

    #[gpui::test]
    fn scroll_bounce_table_keeps_headers_fixed_and_accepts_new_wheel_input(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            BounceTable(cx.new(|cx| TableState::new(BounceDelegate, window, cx)))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let state = view.read_with(cx, |view, _| view.0.clone());
        let header = state.read_with(cx, |state, _| state.col_groups[0].bounds);
        let wheel = |cx: &mut gpui::VisualTestContext, dy| {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(100.), px(100.)),
                delta: gpui::ScrollDelta::Lines(gpui::point(0., dy)),
                ..Default::default()
            });
        };
        for (dy, phase) in [
            (-10000., gpui::TouchPhase::Started),
            (0., gpui::TouchPhase::Ended),
        ] {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(100.), px(100.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
                touch_phase: phase,
                ..Default::default()
            });
        }
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let end = state.read_with(cx, |state, _| {
            state
                .vertical_scroll_handle
                .0
                .borrow()
                .base_handle
                .offset()
                .y
        });
        assert!(end < px(0.));
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            state.read_with(cx, |state, _| state.col_groups[0].bounds),
            header
        );
        wheel(cx, 2.);
        assert!(
            state.read_with(cx, |state, _| state
                .vertical_scroll_handle
                .0
                .borrow()
                .base_handle
                .offset()
                .y)
                > end
        );
    }

    #[gpui::test]
    fn programmatic_selection_keeps_the_viewport_but_keyboard_reveals(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            BounceTable(cx.new(|cx| TableState::new(BounceDelegate, window, cx)))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let state = view.read_with(cx, |view, _| view.0.clone());
        let offset = |cx: &mut gpui::VisualTestContext| {
            state.read_with(cx, |state, _| {
                state
                    .vertical_scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .offset()
                    .y
            })
        };

        // Select row 0, then scroll far away from it.
        state.update(cx, |state, cx| state.set_selected_row(0, cx));
        state.update(cx, |state, cx| state.scroll_to_row(39, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let scrolled = offset(cx);
        assert!(scrolled < px(0.));

        // A refresh re-asserts the selection on another off-screen row.
        state.update(cx, |state, cx| state.set_selected_row(2, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(offset(cx), scrolled);
        state.update(cx, |state, cx| state.set_selected_cell(1, 0, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(offset(cx), scrolled);
        state.update(cx, |state, cx| {
            state.set_selection(TableSelection::Row(3), cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(offset(cx), scrolled);

        // Keyboard navigation still brings the selection into view.
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.action_select_next(&SelectDown, window, cx)
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_row()),
            Some(4)
        );
        assert!(offset(cx) > scrolled);
    }

    struct ThreeRowsDelegate;

    impl TableDelegate for ThreeRowsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            1
        }
        fn rows_count(&self, _: &App) -> usize {
            3
        }
        fn column(&self, _: usize, _: &App) -> Column {
            Column::new("value", "Value")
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

    /// Holds the table, and counts how often it is drawn.
    struct StripedPanel {
        table: Entity<TableState<ThreeRowsDelegate>>,
        renders: usize,
    }

    impl Render for StripedPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            div()
                .size_full()
                .child(DataTable::new(&self.table).stripe(true))
        }
    }

    /// Draws the panel as a cached view, the way `TabPanel` draws a dock panel.
    struct CachedPanel(Entity<StripedPanel>);

    impl Render for CachedPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(240.))
                .h(px(400.))
                .child(AnyView::from(self.0.clone()).cached(StyleRefinement::default().size_full()))
        }
    }

    /// The filler rows a striped table adds below its last row must not make
    /// it scroll, and so notify, every time it is drawn. That kept a cached
    /// view holding the table from ever being reused.
    #[gpui::test]
    fn striped_table_with_few_rows_lets_a_cached_view_be_reused(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let table = cx.new(|cx| TableState::new(ThreeRowsDelegate, window, cx));
            CachedPanel(cx.new(|_| StripedPanel { table, renders: 0 }))
        });
        let panel = view.read_with(cx, |view, _| view.0.clone());
        let table = panel.read_with(cx, |panel, _| panel.table.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        // Drawn again now that it knows its height, with the filler rows.
        table.update(cx, |_, cx| cx.notify());
        draw(cx);
        let renders = panel.read_with(cx, |panel, _| panel.renders);
        draw(cx);
        draw(cx);
        assert_eq!(panel.read_with(cx, |panel, _| panel.renders), renders);
    }

    struct StripedTable(Entity<TableState<ThreeRowsDelegate>>, Pixels);

    impl Render for StripedTable {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(240.))
                .h(self.1)
                .child(DataTable::new(&self.0).stripe(true))
        }
    }

    /// Growing a striped table fills the new height down to its bottom edge, with a cut-off last stripe.
    #[gpui::test]
    fn a_striped_table_is_filled_to_its_bottom_after_growing(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            StripedTable(
                cx.new(|cx| TableState::new(ThreeRowsDelegate, window, cx)),
                px(200.),
            )
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        // The first frame learns the table's height, the second fills it.
        draw(cx);
        draw(cx);
        view.update(cx, |view, cx| {
            view.1 = px(400.);
            cx.notify();
        });
        draw(cx);
        cx.update(|window, cx| {
            let even = cx.theme().tokens.table_even.background;
            let scale = window.scale_factor();
            let bottom = window
                .painted_quads()
                .iter()
                .filter(|quad| quad.background == even)
                .map(|quad| quad.bounds.bottom().0 / scale)
                .fold(0., f32::max);
            assert!(bottom >= 400., "the stripes end at {bottom}");
        });
    }

    /// Frozen rows sit above the list, but they are rows of the table: the
    /// stripes below the last row go on with the rows above them.
    #[gpui::test]
    fn the_stripes_below_the_rows_count_the_frozen_rows(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            StripedTable(
                cx.new(|cx| TableState::new(ThreeRowsDelegate, window, cx).frozen_rows(1)),
                px(400.),
            )
        });
        // The first frame learns the table's height, the second fills it.
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        // The list holds rows 1 and 2, so its fillers are rows 3, 4 and on.
        let fillers: Vec<_> = (2..8)
            .map(|ix| {
                let selector: &'static str = Box::leak(format!("table-filler:{ix}").into());
                (ix, cx.debug_bounds(selector).expect("a filler row"))
            })
            .collect();
        cx.update(|window, cx| {
            let even = cx.theme().tokens.table_even.background;
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            for (ix, bounds) in fillers {
                let drawn = bounds.scale(scale);
                let striped = quads
                    .iter()
                    .any(|quad| quad.bounds == drawn && quad.background == even);
                assert_eq!(striped, (1 + ix) % 2 != 0, "filler {ix}");
            }
        });
    }

    impl TableDelegate for WidthsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            6
        }

        fn rows_count(&self, _: &App) -> usize {
            0
        }

        fn column(&self, col_ix: usize, _: &App) -> Column {
            match col_ix {
                0 => Column::new("narrow", "Narrow")
                    .min_width(px(80.))
                    .width(px(40.)),
                1 => Column::new("wide", "Wide")
                    .max_width(px(120.))
                    .width(px(300.)),
                // `width` alone below the default `min_width` of 20px.
                2 => Column::new("tiny", "Tiny").width(px(10.)),
                // The default resize protection does not limit initial width.
                3 => Column::new("wide_default", "Wide Default").width(px(2000.)),
                // Applications can explicitly allow wider resize ranges.
                4 => Column::new("wide_explicit", "Wide Explicit")
                    .max_width(px(2400.))
                    .width(px(2000.)),
                // `min_width` above `max_width` must not panic.
                _ => Column::new("inverted", "Inverted")
                    .min_width(px(200.))
                    .max_width(px(100.)),
            }
        }

        fn render_td(
            &mut self,
            _: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn column_resize_bounds_preserve_initial_widths(cx: &mut TestAppContext) {
        cx.skip_drawing();
        let window = cx.add_window(|window, cx| TableState::new(WidthsDelegate, window, cx));

        window
            .update(cx, |table, window, cx| {
                let widths = |table: &TableState<WidthsDelegate>| {
                    table
                        .col_groups
                        .iter()
                        .map(|col_group| col_group.width)
                        .collect::<Vec<_>>()
                };
                assert_eq!(
                    widths(table),
                    [px(40.), px(300.), px(10.), px(2000.), px(2000.), px(100.)]
                );

                for ix in 0..table.col_groups.len() {
                    table.resize_cols(ix, px(10000.), window, cx);
                }
                assert_eq!(
                    widths(table),
                    [
                        px(1200.),
                        px(120.),
                        px(1200.),
                        px(1200.),
                        px(2400.),
                        px(100.)
                    ]
                );

                for ix in 0..table.col_groups.len() {
                    table.resize_cols(ix, px(-100.), window, cx);
                }
                assert_eq!(
                    widths(table),
                    [px(80.), px(20.), px(20.), px(20.), px(20.), px(100.)]
                );
            })
            .unwrap();
    }

    struct EmptyRowsDelegate;

    impl TableDelegate for EmptyRowsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            1
        }

        fn rows_count(&self, _: &App) -> usize {
            0
        }

        fn column(&self, _: usize, _: &App) -> Column {
            Column::new("value", "Value")
        }

        fn render_td(
            &mut self,
            _: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div()
        }
    }

    struct GroupedWidthsDelegate;

    impl TableDelegate for GroupedWidthsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            4
        }

        fn rows_count(&self, _: &App) -> usize {
            1
        }

        fn column(&self, col_ix: usize, _: &App) -> Column {
            Column::new(format!("col-{col_ix}"), format!("Col {col_ix}"))
                .width([100., 200., 300., 400.][col_ix])
        }

        fn group_headers(&self, _: &App) -> Option<Vec<Vec<ColumnGroup>>> {
            Some(vec![vec![
                ColumnGroup::new("First", 2),
                ColumnGroup::new("Second", 2),
            ]])
        }

        fn render_td(
            &mut self,
            _: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div()
        }
    }

    /// A group header cell is as wide as the columns it spans. Moving a column
    /// reorders `col_groups`, so the layout that holds those widths has to be
    /// rebuilt as well, or the group headers keep the old spans.
    #[gpui::test]
    fn moving_a_column_rebuilds_the_group_header_layout(cx: &mut TestAppContext) {
        cx.skip_drawing();
        let window = cx.add_window(|window, cx| TableState::new(GroupedWidthsDelegate, window, cx));
        window
            .update(cx, |table, window, cx| {
                let group_widths = |table: &TableState<GroupedWidthsDelegate>| {
                    table.header_layout[0]
                        .iter()
                        .map(|cell| cell.width)
                        .collect::<Vec<_>>()
                };
                assert_eq!(group_widths(table), vec![px(300.), px(700.)]);

                table.move_column(0, 2, window, cx);

                assert_eq!(
                    table.col_origins,
                    vec![px(0.), px(200.), px(500.), px(600.), px(1000.)]
                );
                assert_eq!(group_widths(table), vec![px(500.), px(500.)]);
            })
            .unwrap();
    }

    /// Page keys move the selection within the rows; an empty table has none,
    /// so they must leave the selection alone, as arrow navigation does.
    #[gpui::test]
    fn page_navigation_keeps_an_empty_table_unselected(cx: &mut TestAppContext) {
        use std::{cell::RefCell, rc::Rc};

        cx.skip_drawing();
        let window = cx.add_window(|window, cx| TableState::new(EmptyRowsDelegate, window, cx));
        let selected_rows = Rc::new(RefCell::new(Vec::new()));

        window
            .update(cx, |table, window, cx| {
                let selected_rows = selected_rows.clone();
                let _subscription = cx.subscribe_self(move |_, event: &TableEvent, _| {
                    if let TableEvent::SelectRow(row_ix) = event {
                        selected_rows.borrow_mut().push(*row_ix);
                    }
                });

                table.action_select_page_up(&SelectPageUp, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::None,
                    "PageUp must not select a row that does not exist"
                );

                table.action_select_page_down(&SelectPageDown, window, cx);
                assert_eq!(table.selection(), TableSelection::None);
            })
            .unwrap();

        assert!(
            selected_rows.borrow().is_empty(),
            "an empty table must not emit SelectRow, got rows {:?}",
            selected_rows.borrow()
        );
    }

    /// The rows can be filtered after one was selected. The keys move on to a
    /// row the table still has, never to one that is gone.
    #[gpui::test]
    fn keys_move_off_a_row_that_is_gone(cx: &mut TestAppContext) {
        struct FilteredDelegate(usize);

        impl TableDelegate for FilteredDelegate {
            fn columns_count(&self, _: &App) -> usize {
                2
            }
            fn rows_count(&self, _: &App) -> usize {
                self.0
            }
            fn column(&self, col_ix: usize, _: &App) -> Column {
                Column::new(format!("col-{col_ix}"), "Column")
            }
            fn render_td(
                &mut self,
                _: usize,
                _: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                div()
            }
        }

        type Table = TableState<FilteredDelegate>;
        type Key = fn(&mut Table, &mut Window, &mut Context<Table>);
        let keys: [(&str, Key); 8] = [
            ("up", |t, w, cx| t.action_select_prev(&SelectUp, w, cx)),
            ("down", |t, w, cx| t.action_select_next(&SelectDown, w, cx)),
            ("pageup", |t, w, cx| {
                t.action_select_page_up(&SelectPageUp, w, cx)
            }),
            ("pagedown", |t, w, cx| {
                t.action_select_page_down(&SelectPageDown, w, cx)
            }),
            ("left", |t, w, cx| {
                t.action_select_prev_col(&SelectPrevColumn, w, cx)
            }),
            ("right", |t, w, cx| {
                t.action_select_next_col(&SelectNextColumn, w, cx)
            }),
            ("home", |t, w, cx| {
                t.action_select_first_column(&SelectFirst, w, cx)
            }),
            ("end", |t, w, cx| {
                t.action_select_last_column(&SelectLast, w, cx)
            }),
        ];

        cx.skip_drawing();
        let window = cx.add_window(|window, cx| {
            TableState::new(FilteredDelegate(10), window, cx).loop_selection(false)
        });
        window
            .update(cx, |table, window, cx| {
                for (name, key) in keys {
                    table.delegate_mut().0 = 10;
                    table.set_selected_cell(8, 1, cx);
                    table.delegate_mut().0 = 3;
                    table.refresh(cx);
                    key(table, window, cx);
                    let row_ix = table.selected_cell().map(|(row_ix, _)| row_ix);
                    assert_eq!(row_ix, Some(2), "{name} in the cells");
                }

                for (name, key) in &keys[..4] {
                    table.delegate_mut().0 = 10;
                    table.set_selected_row(8, cx);
                    table.delegate_mut().0 = 3;
                    table.refresh(cx);
                    key(table, window, cx);
                    assert_eq!(table.selected_row(), Some(2), "{name} in the rows");
                }

                // Without rows there is nothing to move on to.
                table.set_selected_cell(1, 0, cx);
                table.delegate_mut().0 = 0;
                table.refresh(cx);
                for (name, key) in keys {
                    key(table, window, cx);
                    assert_eq!(table.selected_cell(), Some((1, 0)), "{name} without rows");
                }
            })
            .unwrap();
    }

    #[test]
    fn table_cell_id_packs_row_and_col_without_collisions() {
        assert_eq!(table_cell_id(0, 0), ElementId::from(("table-cell", 0u64)));
        assert_eq!(
            table_cell_id(3, 1),
            ElementId::from(("table-cell", (3u64 << 32) | 1u64))
        );
        assert_ne!(table_cell_id(1, 2), table_cell_id(2, 1));
        assert_ne!(table_cell_id(0, 1), table_cell_id(1, 0));
        assert_ne!(table_cell_id(2, 0), table_cell_id(2, 1));
        assert_eq!(
            table_cell_id(u32::MAX as usize, u32::MAX as usize),
            ElementId::from(("table-cell", u64::MAX))
        );
        #[cfg(target_pointer_width = "64")]
        {
            let big = (u32::MAX as usize) + 1;
            assert_eq!(
                table_cell_id(big, 0),
                ElementId::from(format!("table-cell-{}:0", big))
            );
            assert_ne!(table_cell_id(big, 0), table_cell_id(0, big));
        }
    }

    #[test]
    fn visible_scrollable_col_range_handles_empty_single_scrolled_and_zero_viewport() {
        let origins_from_widths = |widths: &[f32]| -> Vec<Pixels> {
            let mut origins = Vec::with_capacity(widths.len() + 1);
            let mut acc = px(0.);
            origins.push(acc);
            for &w in widths {
                acc += px(w);
                origins.push(acc);
            }
            origins
        };

        // Empty columns.
        assert_eq!(
            visible_scrollable_col_range(&[px(0.)], 0..0, px(0.), px(400.)),
            0..0
        );

        // Zero or negative viewport renders nothing instead of all columns.
        let ten_cols = origins_from_widths(&[100.; 10]);
        assert_eq!(
            visible_scrollable_col_range(&ten_cols, 0..10, px(0.), px(0.)),
            0..0
        );
        assert_eq!(
            visible_scrollable_col_range(&ten_cols, 0..10, px(0.), px(-20.)),
            0..0
        );

        // Single scrollable column fitting inside viewport (with and without fixed prefix).
        let one_col = origins_from_widths(&[180.]);
        assert_eq!(
            visible_scrollable_col_range(&one_col, 0..1, px(0.), px(640.)),
            0..1
        );
        let fixed_plus_one = origins_from_widths(&[180., 180.]);
        assert_eq!(
            visible_scrollable_col_range(&fixed_plus_one, 1..2, px(0.), px(460.)),
            0..1
        );

        // Unscrolled: viewport 0..300 reaches the end of col 2 (`past_end = 3`),
        // matching `VirtualList::visible_range`'s `(past_end + 2).min(count)` = 5.
        assert_eq!(
            visible_scrollable_col_range(&ten_cols, 0..10, px(0.), px(300.)),
            0..5
        );

        // Scrolled mid-way with 1 left-fixed and 1 right-fixed column (8 scrollable cols).
        // Scrollable widths are 100px each; viewport 250..550 spans rel cols 2..=5 + 1 overdraw -> 2..7.
        assert_eq!(
            visible_scrollable_col_range(&ten_cols, 1..9, px(250.), px(300.)),
            2..7
        );

        // Scrolled to end: clamps cleanly to scrollable count.
        assert_eq!(
            visible_scrollable_col_range(&ten_cols, 1..9, px(500.), px(300.)),
            5..8
        );
    }

    /// Rows added to the delegate show right after `refresh`, without waiting
    /// for something else to draw the table.
    #[gpui::test]
    fn refresh_draws_the_table_again(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        struct GrowingDelegate(usize, Rc<Cell<usize>>);

        impl TableDelegate for GrowingDelegate {
            fn columns_count(&self, _: &App) -> usize {
                2
            }
            fn rows_count(&self, _: &App) -> usize {
                self.0
            }
            fn column(&self, col_ix: usize, _: &App) -> Column {
                Column::new(format!("col-{col_ix}"), "Column")
            }
            fn render_td(
                &mut self,
                row_ix: usize,
                _: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                self.1.set(self.1.get().max(row_ix + 1));
                div()
            }
        }

        struct GrowingTable(Entity<TableState<GrowingDelegate>>);

        impl Render for GrowingTable {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(240.)).h(px(400.)).child(DataTable::new(&self.0))
            }
        }

        cx.update(crate::init);
        let drawn_rows = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let delegate = GrowingDelegate(3, drawn_rows.clone());
            GrowingTable(cx.new(|cx| TableState::new(delegate, window, cx)))
        });
        cx.run_until_parked();
        assert_eq!(drawn_rows.get(), 3);

        let table = view.read_with(cx, |view, _| view.0.clone());
        table.update(cx, |table, cx| {
            table.delegate_mut().0 = 5;
            table.refresh(cx);
        });
        cx.run_until_parked();
        assert_eq!(drawn_rows.get(), 5);
    }

    struct WideScrollDelegate;

    impl TableDelegate for WideScrollDelegate {
        fn columns_count(&self, _: &App) -> usize {
            10
        }

        fn rows_count(&self, _: &App) -> usize {
            3
        }

        fn column(&self, col_ix: usize, _: &App) -> Column {
            Column::new(format!("col-{col_ix}"), format!("Col {col_ix}")).width(px(100.))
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

    struct WideScrollTable(Entity<TableState<WideScrollDelegate>>);

    impl Render for WideScrollTable {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(320.)).h(px(200.)).child(DataTable::new(&self.0))
        }
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn frozen_rows_follow_horizontal_scroll(cx: &mut TestAppContext) {
        use gpui_base::test_support::find;

        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            WideScrollTable(
                cx.new(|cx| TableState::new(WideScrollDelegate, window, cx).frozen_rows(1)),
            )
        });
        let table = view.read_with(cx, |view, _| view.0.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        draw(cx);
        cx.update(|_, cx| table.update(cx, |table, cx| table.scroll_to_col(8, cx)));
        draw(cx);
        draw(cx);
        cx.update(|window, cx| {
            let header = table.read(cx).col_groups[8].bounds;
            for row in [0, 1] {
                let cell = find(window, &[], &table_cell_id(row, 8)).unwrap();
                assert!(cell.visible());
                assert_eq!(cell.bounds().origin.x, header.origin.x);
            }
        });
    }

    struct FixedLeftScrollDelegate;

    impl TableDelegate for FixedLeftScrollDelegate {
        fn columns_count(&self, _: &App) -> usize {
            10
        }

        fn rows_count(&self, _: &App) -> usize {
            3
        }

        fn column(&self, col_ix: usize, _: &App) -> Column {
            let column =
                Column::new(format!("col-{col_ix}"), format!("Col {col_ix}")).width(px(100.));
            if col_ix < 2 {
                column.fixed_left()
            } else {
                column
            }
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

    struct FixedLeftScrollTable(Entity<TableState<FixedLeftScrollDelegate>>);

    impl Render for FixedLeftScrollTable {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(320.)).h(px(200.)).child(DataTable::new(&self.0))
        }
    }

    /// A left-fixed column is always in view, so scrolling to it keeps the
    /// horizontal offset, exactly like a right-fixed column.
    #[gpui::test]
    fn scroll_to_a_left_fixed_column_keeps_the_horizontal_offset(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            FixedLeftScrollTable(cx.new(|cx| TableState::new(FixedLeftScrollDelegate, window, cx)))
        });
        let table = view.read_with(cx, |view, _| view.0.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        draw(cx);

        cx.update(|_, cx| table.update(cx, |table, cx| table.scroll_to_col(8, cx)));
        draw(cx);
        let scrolled = cx.update(|_, cx| table.read(cx).horizontal_scroll_handle.offset().x);
        assert!(
            scrolled < px(0.),
            "expected a scrolled table, got {scrolled:?}"
        );

        cx.update(|_, cx| table.update(cx, |table, cx| table.scroll_to_col(0, cx)));
        draw(cx);
        assert_eq!(
            cx.update(|_, cx| table.read(cx).horizontal_scroll_handle.offset().x),
            scrolled,
            "scrolling to a left-fixed column must not move the offset"
        );
    }

    #[gpui::test]
    fn deferred_scroll_to_col_applies_on_first_layout(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let table = cx.new(|cx| TableState::new(WideScrollDelegate, window, cx));
            // Call `scroll_to_col` before the first frame has laid out the viewport.
            table.update(cx, |table, cx| table.scroll_to_col(8, cx));
            assert_eq!(table.read(cx).pending_scroll_to_col, Some(8));
            assert_eq!(table.read(cx).horizontal_scroll_handle.offset().x, px(0.));
            WideScrollTable(table)
        });
        let table = view.read_with(cx, |view, _| view.0.clone());

        // Ensure a frame has laid out the viewport and consumed `pending_scroll_to_col`.
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert_eq!(
            table.read_with(cx, |state, _| state.pending_scroll_to_col),
            None
        );
        let (offset_x, visible_cols) = table.read_with(cx, |state, _| {
            (
                state.horizontal_scroll_handle.offset().x,
                state.visible_range().cols().clone(),
            )
        });
        assert!(
            offset_x < px(0.),
            "expected negative offset, got {offset_x:?}"
        );
        assert!(
            visible_cols.contains(&8),
            "expected column 8 in visible range, got {visible_cols:?}"
        );
    }

    struct SelectableColumnsDelegate;

    impl TableDelegate for SelectableColumnsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            2
        }
        fn rows_count(&self, _: &App) -> usize {
            3
        }
        fn column(&self, col_ix: usize, _: &App) -> Column {
            let column =
                Column::new(format!("col-{col_ix}"), format!("Col {col_ix}")).width(px(120.));
            if col_ix == 1 {
                column.selectable(false)
            } else {
                column
            }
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

    /// A column that opts out of selection keeps its cells out of the
    /// selection when they are clicked, as `Column::selectable` documents.
    /// Columns that did not opt out still select normally.
    #[gpui::test]
    fn clicking_a_cell_in_a_non_selectable_column_keeps_the_selection(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseClickEvent, MouseUpEvent};

        cx.skip_drawing();
        let window = cx.add_window(|window, cx| {
            TableState::new(SelectableColumnsDelegate, window, cx).cell_selectable(true)
        });

        window
            .update(cx, |table, window, cx| {
                let click_cell =
                    |table: &mut TableState<SelectableColumnsDelegate>,
                     row: usize,
                     col: usize,
                     window: &mut Window,
                     cx: &mut Context<TableState<SelectableColumnsDelegate>>| {
                        let position = point(px(10.), px(10.));
                        let click = ClickEvent::Mouse(MouseClickEvent {
                            down: MouseDownEvent {
                                button: MouseButton::Left,
                                position,
                                modifiers: Modifiers::default(),
                                click_count: 1,
                                first_mouse: false,
                            },
                            up: MouseUpEvent {
                                button: MouseButton::Left,
                                position,
                                modifiers: Modifiers::default(),
                                click_count: 1,
                            },
                        });
                        table.on_cell_click(&click, row, col, window, cx);
                    };

                click_cell(table, 0, 1, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::None,
                    "a non-selectable column must not select its cells"
                );

                click_cell(table, 0, 0, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Cell(0, 0),
                    "a selectable column still selects its cells"
                );
            })
            .unwrap();
    }

    struct MixedSelectableColumnsDelegate;

    impl TableDelegate for MixedSelectableColumnsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            3
        }
        fn rows_count(&self, _: &App) -> usize {
            2
        }
        fn column(&self, col_ix: usize, _: &App) -> Column {
            Column::new(format!("col-{col_ix}"), format!("Col {col_ix}"))
                .width(px(120.))
                .selectable(col_ix != 1)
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

    /// Keyboard navigation holds the same contract as clicks: the selected
    /// cell never lands on a `Column::selectable(false)` column, it skips over
    /// one to the next selectable column, and it wraps when loop selection is
    /// on.
    #[gpui::test]
    fn keyboard_navigation_skips_non_selectable_columns(cx: &mut TestAppContext) {
        cx.skip_drawing();
        let window = cx.add_window(|window, cx| {
            TableState::new(MixedSelectableColumnsDelegate, window, cx)
                .cell_selectable(true)
                .loop_selection(true)
        });

        window
            .update(cx, |table, window, cx| {
                table.set_selected_cell(0, 0, cx);

                table.action_select_next_col(&SelectNextColumn, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Cell(0, 2),
                    "Right skips the non-selectable column"
                );

                table.action_select_next_col(&SelectNextColumn, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Cell(0, 0),
                    "Right wraps around the end"
                );

                table.action_select_prev_col(&SelectPrevColumn, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Cell(0, 2),
                    "Left wraps around the start"
                );

                table.action_select_prev_col(&SelectPrevColumn, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Cell(0, 0),
                    "Left skips the non-selectable column"
                );

                table.action_select_last_column(&SelectLast, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Cell(0, 2),
                    "End lands on a selectable column"
                );

                table.action_select_first_column(&SelectFirst, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Cell(0, 0),
                    "Home lands on a selectable column"
                );

                table.set_selected_col(0, cx);
                table.action_select_next_col(&SelectNextColumn, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::Column(2),
                    "column selection skips the non-selectable column"
                );
            })
            .unwrap();
    }
    struct GroupedFixedDelegate;

    impl TableDelegate for GroupedFixedDelegate {
        fn columns_count(&self, _: &App) -> usize {
            4
        }

        fn rows_count(&self, _: &App) -> usize {
            1
        }

        fn column(&self, col_ix: usize, _: &App) -> Column {
            let column =
                Column::new(format!("col-{col_ix}"), format!("Col {col_ix}")).width(px(100.));
            if col_ix == 0 {
                column.fixed_left()
            } else {
                column
            }
        }

        fn group_headers(&self, _: &App) -> Option<Vec<Vec<ColumnGroup>>> {
            // The first group spans the fixed column and the first scrollable
            // one, so it crosses the fixed header boundary.
            Some(vec![vec![
                ColumnGroup::new("First", 2),
                ColumnGroup::new("Second", 2),
            ]])
        }

        fn render_td(
            &mut self,
            _: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div()
        }
    }

    /// A group header spanning a fixed-column boundary is split between the
    /// fixed header section and the scrolling one. Each section must stay as
    /// wide as its own columns, or every column after it shifts away from the
    /// body cells below.
    #[gpui::test]
    fn a_group_across_a_fixed_boundary_keeps_header_columns_aligned(cx: &mut TestAppContext) {
        struct GroupedFixedTable(Entity<TableState<GroupedFixedDelegate>>);

        impl Render for GroupedFixedTable {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(400.))
                    .h(px(200.))
                    .child(DataTable::new(&self.0).bordered(false))
            }
        }

        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            GroupedFixedTable(cx.new(|cx| TableState::new(GroupedFixedDelegate, window, cx)))
        });
        let table = view.read_with(cx, |view, _| view.0.clone());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let table = table.read(cx);
            assert_eq!(
                table.fixed_head_cols_bounds.size.width,
                px(100.),
                "the fixed section holds one 100px column"
            );
            for ix in 0..table.col_groups.len() {
                assert_eq!(
                    table.col_groups[ix].bounds.left(),
                    table.col_groups[0].bounds.left() + table.col_origins[ix],
                    "header column {ix} must sit above its column"
                );
            }
        });
    }

    struct KeyboardColumnsDelegate;

    impl TableDelegate for KeyboardColumnsDelegate {
        fn columns_count(&self, _: &App) -> usize {
            2
        }

        fn rows_count(&self, _: &App) -> usize {
            2
        }

        fn column(&self, col_ix: usize, _: &App) -> Column {
            Column::new(format!("col-{col_ix}"), format!("Col {col_ix}"))
        }

        fn render_td(
            &mut self,
            _: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div()
        }
    }

    /// `col_selectable(false)` takes the column out of the selection, as it
    /// already does for a header click, so the column keys must not select or
    /// move one. Row navigation is not column selection and keeps working.
    #[gpui::test]
    fn keyboard_column_navigation_honors_col_selectable(cx: &mut TestAppContext) {
        cx.skip_drawing();
        let window = cx.add_window(|window, cx| {
            TableState::new(KeyboardColumnsDelegate, window, cx).col_selectable(false)
        });

        window
            .update(cx, |table, window, cx| {
                table.action_select_next_col(&SelectNextColumn, window, cx);
                assert_eq!(
                    table.selection(),
                    TableSelection::None,
                    "Right must not select a column when col_selectable is off"
                );

                table.set_selected_col(1, cx);
                table.action_select_prev_col(&SelectPrevColumn, window, cx);
                assert_eq!(
                    table.selected_col(),
                    Some(1),
                    "Left must not move the column selection"
                );
                table.action_select_first_column(&SelectFirst, window, cx);
                assert_eq!(
                    table.selected_col(),
                    Some(1),
                    "Home must not move the column selection"
                );
                table.action_select_last_column(&SelectLast, window, cx);
                assert_eq!(
                    table.selected_col(),
                    Some(1),
                    "End must not move the column selection"
                );

                // Row selection is not column selection and still works.
                table.clear_selection(cx);
                table.action_select_first_column(&SelectFirst, window, cx);
                assert_eq!(table.selected_row(), Some(0));
                table.action_select_last_column(&SelectLast, window, cx);
                assert_eq!(table.selected_row(), Some(1));
            })
            .unwrap();
    }

    mod fill_column {
        use super::*;

        struct FillDelegate {
            columns: Vec<Column>,
            fill: Vec<usize>,
            groups: Option<Vec<ColumnGroup>>,
        }

        impl FillDelegate {
            fn new(columns: Vec<Column>, fill: impl Into<Vec<usize>>) -> Self {
                Self {
                    columns,
                    fill: fill.into(),
                    groups: None,
                }
            }
        }

        impl TableDelegate for FillDelegate {
            fn columns_count(&self, _: &App) -> usize {
                self.columns.len()
            }

            fn rows_count(&self, _: &App) -> usize {
                4
            }

            fn column(&self, col_ix: usize, _: &App) -> Column {
                self.columns[col_ix].clone()
            }

            fn fill_column(&self, col_ix: usize, _: &App) -> bool {
                self.fill.contains(&col_ix)
            }

            fn group_headers(&self, _: &App) -> Option<Vec<Vec<ColumnGroup>>> {
                self.groups.clone().map(|groups| vec![groups])
            }

            fn render_td(
                &mut self,
                row_ix: usize,
                col_ix: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .debug_selector(move || format!("cell-{row_ix}-{col_ix}"))
            }

            fn render_last_empty_col(
                &mut self,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                div()
                    .w_3()
                    .h_full()
                    .flex_shrink_0()
                    .debug_selector(|| "last-empty-col".into())
            }
        }

        struct Harness {
            table: Entity<TableState<FillDelegate>>,
            width: Pixels,
            refresh_on_render: bool,
        }

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                if self.refresh_on_render {
                    self.table.update(cx, |table, cx| table.refresh(cx));
                }
                div()
                    .w(self.width)
                    .h(px(200.))
                    .child(DataTable::new(&self.table).bordered(false))
            }
        }

        impl Harness {
            fn open(
                delegate: FillDelegate,
                width: f32,
                configure: impl FnOnce(TableState<FillDelegate>) -> TableState<FillDelegate>,
                cx: &mut TestAppContext,
            ) -> (
                Entity<Self>,
                Entity<TableState<FillDelegate>>,
                &mut gpui::VisualTestContext,
            ) {
                cx.update(crate::init);
                let (view, cx) = cx.add_window_view(|window, cx| Harness {
                    table: cx.new(|cx| configure(TableState::new(delegate, window, cx))),
                    width: px(width),
                    refresh_on_render: false,
                });
                let table = view.read_with(cx, |view, _| view.table.clone());
                (view, table, cx)
            }
        }

        /// Run the frames the table asks for, and return how many there were.
        fn settle(cx: &mut gpui::VisualTestContext) -> usize {
            (0..10)
                .take_while(|_| cx.update(|window, cx| window.simulate_next_frame(cx)) > 0)
                .count()
        }

        /// Draws a single frame, so that what follows sees the first one at
        /// this width.
        fn set_width(view: &Entity<Harness>, width: f32, cx: &mut gpui::VisualTestContext) {
            view.update(cx, |view, cx| {
                view.width = px(width);
                cx.notify();
            });
        }

        fn resize(
            table: &Entity<TableState<FillDelegate>>,
            col_ix: usize,
            width: Pixels,
            cx: &mut gpui::VisualTestContext,
        ) {
            cx.update(|window, cx| {
                table.update(cx, |table, cx| {
                    table.resize_cols(col_ix, width, window, cx);
                })
            });
        }

        fn widths(
            table: &Entity<TableState<FillDelegate>>,
            cx: &mut gpui::VisualTestContext,
        ) -> Vec<f32> {
            table.read_with(cx, |table, _| {
                table
                    .col_groups
                    .iter()
                    .map(|col| f32::from(col.width))
                    .collect()
            })
        }

        fn column(key: &'static str, width: f32) -> Column {
            Column::new(key, key).width(px(width))
        }

        #[gpui::test]
        fn a_fill_column_takes_the_width_the_others_leave(cx: &mut TestAppContext) {
            let delegate = FillDelegate::new(
                vec![
                    column("name", 140.),
                    column("size", 80.),
                    column("the path of the file in its project", 100.).min_width(px(60.)),
                ],
                [2],
            );
            let (view, table, cx) = Harness::open(delegate, 600., |table| table, cx);

            // The header and the body agree in the first frame, and the last
            // column ends at the table's edge.
            assert_eq!(widths(&table, cx), [140., 80., 380.]);
            let header = table.read_with(cx, |table, _| table.col_groups[2].bounds);
            assert_eq!((header.left(), header.right()), (px(220.), px(600.)));
            let row = cx.debug_bounds("cell-0-2").unwrap();
            assert!(row.left() >= px(220.) && row.right() <= px(600.));
            assert!(row.size.width > px(340.));
            assert!(cx.debug_bounds("last-empty-col").is_none());

            // Another column's resize is taken up at once.
            resize(&table, 0, px(200.), cx);
            assert_eq!(widths(&table, cx), [200., 80., 320.]);

            // One fill column needs no second frame to follow the table.
            settle(cx);
            set_width(&view, 500., cx);
            assert_eq!(widths(&table, cx), [200., 80., 220.]);
            assert_eq!(settle(cx), 0);

            // `min_width` holds, in the frame the table narrows, also when the
            // title is wider.
            set_width(&view, 300., cx);
            assert_eq!(widths(&table, cx), [200., 80., 60.]);
        }

        #[gpui::test]
        fn a_resized_fill_column_keeps_its_width_until_refresh(cx: &mut TestAppContext) {
            let delegate = FillDelegate::new(vec![column("name", 100.), column("path", 100.)], [1]);
            let (view, table, cx) = Harness::open(delegate, 600., |table| table, cx);
            assert_eq!(widths(&table, cx), [100., 500.]);

            // Also when it is given the width it already has.
            resize(&table, 1, px(500.), cx);
            set_width(&view, 700., cx);
            assert_eq!(widths(&table, cx), [100., 500.]);
            assert!(cx.debug_bounds("last-empty-col").is_some());

            table.update(cx, |table, cx| table.refresh(cx));
            assert_eq!(widths(&table, cx), [100., 600.]);
        }

        #[gpui::test]
        fn fill_columns_share_the_width_and_keep_their_min_width(cx: &mut TestAppContext) {
            let delegate = FillDelegate::new(
                vec![
                    column("pinned", 100.).fixed_left(),
                    column("name", 100.),
                    column("a", 100.).min_width(px(200.)),
                    column("b", 100.).min_width(px(50.)),
                    column("pinned-right", 100.).fixed_right(),
                ],
                // Fixed columns keep their own width.
                [0, 2, 3, 4],
            );
            let (view, table, cx) = Harness::open(delegate, 800., |table| table, cx);
            assert_eq!(widths(&table, cx), [100., 100., 250., 250., 100.]);

            // An even share of 300 px is below the first column's `min_width`.
            set_width(&view, 600., cx);
            assert_eq!(widths(&table, cx), [100., 100., 200., 100., 100.]);
            resize(&table, 1, px(120.), cx);
            assert_eq!(widths(&table, cx), [100., 120., 200., 80., 100.]);
        }

        #[gpui::test]
        fn a_moved_fill_column_still_fills(cx: &mut TestAppContext) {
            let delegate = FillDelegate::new(vec![column("path", 100.), column("name", 100.)], [0]);
            let (view, table, cx) = Harness::open(delegate, 600., |table| table, cx);
            cx.update(|window, cx| {
                table.update(cx, |table, cx| table.move_column(0, 1, window, cx))
            });
            set_width(&view, 700., cx);
            assert_eq!(widths(&table, cx), [100., 600.]);
        }

        #[gpui::test]
        fn group_headers_follow_a_fill_column(cx: &mut TestAppContext) {
            let mut delegate = FillDelegate::new(
                vec![
                    column("a", 100.),
                    column("b", 100.),
                    column("c", 100.).min_width(px(60.)),
                ],
                [2],
            );
            delegate.groups = Some(vec![
                ColumnGroup::new("Left", 1),
                ColumnGroup::new("Right", 2),
            ]);
            let (view, table, cx) = Harness::open(delegate, 500., |table| table, cx);

            for (width, fill) in [(800., 600.), (500., 300.)] {
                set_width(&view, width, cx);
                assert_eq!(widths(&table, cx), [100., 100., fill]);
                assert_eq!(
                    table.read_with(cx, |table, _| table.header_layout[0][1].width),
                    px(100. + fill)
                );
            }
        }

        #[gpui::test]
        fn columns_uncovered_by_a_narrower_fill_column_get_their_headers(cx: &mut TestAppContext) {
            // The first frame's header has room for the wide column only.
            let delegate = FillDelegate::new(
                vec![
                    column("path", 2400.),
                    column("a", 100.),
                    column("b", 100.),
                    column("c", 100.),
                ],
                [0],
            );
            let (_, table, cx) = Harness::open(delegate, 600., |table| table, cx);
            assert_eq!(widths(&table, cx), [300., 100., 100., 100.]);

            settle(cx);
            let headers = table.read_with(cx, |table, _| {
                let bounds = table.col_groups.iter().map(|col| col.bounds);
                bounds
                    .map(|bounds| (bounds.left(), bounds.right()))
                    .collect::<Vec<_>>()
            });
            assert_eq!(
                headers,
                [(0., 300.), (300., 400.), (400., 500.), (500., 600.)]
                    .map(|(left, right)| (px(left), px(right)))
            );
        }

        #[gpui::test]
        fn a_table_refreshed_on_every_render_stops_asking_for_frames(cx: &mut TestAppContext) {
            // A third of 500 px is not a whole number of device pixels, so the
            // header is laid out at other widths than `refresh` computes.
            let columns = ["a", "b", "c"].map(|key| column(key, 100.)).to_vec();
            let mut delegate = FillDelegate::new(columns, [0, 1, 2]);
            delegate.groups = Some(vec![ColumnGroup::new("All", 3)]);
            let (view, _, cx) = Harness::open(delegate, 800., |table| table, cx);
            view.update(cx, |view, _| view.refresh_on_render = true);
            set_width(&view, 500., cx);
            assert!(settle(cx) <= 1);
        }

        #[gpui::test]
        fn fill_columns_scrolled_out_of_the_header_share_the_width(cx: &mut TestAppContext) {
            let columns = (0..10)
                .map(|ix| Column::new(format!("c-{ix}"), "C").width(px(100.)))
                .map(|column| column.min_width(px(100.)))
                .collect();
            let (view, table, cx) =
                Harness::open(FillDelegate::new(columns, [0, 9]), 500., |table| table, cx);
            assert_eq!(widths(&table, cx), [100.; 10]);

            // The header renders only the first of the two when this frame
            // starts.
            set_width(&view, 1400., cx);
            let widths = widths(&table, cx);
            assert_eq!((widths[0], widths[9]), (300., 300.));
        }

        #[gpui::test]
        fn a_fill_column_takes_the_width_of_removed_fixed_columns(cx: &mut TestAppContext) {
            // The header starts too narrow to render the fill column.
            let mut columns = vec![column("pinned", 600.).fixed_left()];
            columns.extend((0..6).map(|_| column("c", 100.)));
            columns.push(column("path", 100.));
            let delegate = FillDelegate::new(columns, [7]);
            let (_, table, cx) = Harness::open(delegate, 900., |table| table, cx);
            assert_eq!(widths(&table, cx)[7], 20.);

            cx.update(|_, cx| {
                table.update(cx, |table, cx| {
                    table.delegate_mut().columns.remove(0);
                    table.delegate_mut().fill = vec![6];
                    table.refresh(cx);
                    cx.notify();
                })
            });
            // The frame `notify` asked for is enough.
            assert_eq!(widths(&table, cx)[6], 300.);
        }

        #[gpui::test]
        fn frozen_rows_and_row_headers_leave_room_for_a_fill_column(cx: &mut TestAppContext) {
            let delegate = FillDelegate::new(vec![column("name", 100.), column("path", 100.)], [1]);
            let (_, table, cx) = Harness::open(
                delegate,
                600.,
                |table| table.frozen_rows(1).cell_selectable(true).row_header(true),
                cx,
            );
            // The number of frozen rows depends on the height measured in the
            // first frame.
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let header = table.read_with(cx, |table, _| table.col_groups[1].bounds);
            assert!(header.left() > px(100.));
            assert_eq!(header.right(), px(600.));
            let frozen = cx.debug_bounds("cell-0-1").unwrap();
            let scrolled = cx.debug_bounds("cell-1-1").unwrap();
            assert_eq!(
                (frozen.left(), frozen.right()),
                (scrolled.left(), scrolled.right())
            );
            assert!(frozen.left() >= header.left() && frozen.right() <= header.right());
            assert!(cx.debug_bounds("last-empty-col").is_none());
        }
    }

    mod multiple_selection {
        use std::{cell::Cell, rc::Rc};

        use gpui::{
            Context, Entity, Modifiers, Render, TestAppContext, VisualTestContext, Window, div,
        };

        use super::*;
        use crate::{
            SelectionChange,
            table::{Column, DataTable},
        };

        struct SelectDelegate {
            ids: Vec<u64>,
            keyed: bool,
            key_calls: Rc<Cell<usize>>,
        }

        impl SelectDelegate {
            fn new(rows: usize, keyed: bool) -> Self {
                Self {
                    ids: (0..rows as u64).collect(),
                    keyed,
                    key_calls: Rc::default(),
                }
            }
        }

        impl TableDelegate for SelectDelegate {
            fn columns_count(&self, _: &App) -> usize {
                1
            }
            fn rows_count(&self, _: &App) -> usize {
                self.ids.len()
            }
            fn column(&self, _: usize, _: &App) -> Column {
                Column::new("id", "Id")
            }
            fn row_key(&self, row_ix: usize, _: &App) -> Option<SelectionKey> {
                self.key_calls.set(self.key_calls.get() + 1);
                if self.keyed {
                    self.ids.get(row_ix).map(|id| SelectionKey::from(*id))
                } else {
                    None
                }
            }
            fn render_td(
                &mut self,
                _: usize,
                _: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                div()
            }
        }

        struct SelectTable {
            table: Entity<TableState<SelectDelegate>>,
            events: Rc<Cell<usize>>,
            _subscription: gpui::Subscription,
        }

        impl Render for SelectTable {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(400.))
                    .h(px(300.))
                    .child(DataTable::new(&self.table))
            }
        }

        /// Opens a painted table and returns it with a count of its
        /// selection change events.
        fn open_table(
            cx: &mut TestAppContext,
            delegate: SelectDelegate,
            multiple: bool,
        ) -> (
            Entity<TableState<SelectDelegate>>,
            Rc<Cell<usize>>,
            &mut VisualTestContext,
        ) {
            cx.update(crate::init);
            let (view, cx) = cx.add_window_view(|window, cx| {
                let table = cx.new(|cx| TableState::new(delegate, window, cx).multiple(multiple));
                let events = Rc::new(Cell::new(0));
                let selection_events = table.read(cx).selection_events().clone();
                let _subscription = cx.subscribe(&selection_events, {
                    let events = events.clone();
                    move |_, _, _: &SelectionChange, _| events.set(events.get() + 1)
                });
                SelectTable {
                    table,
                    events,
                    _subscription,
                }
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let (table, events) =
                view.read_with(cx, |view, _| (view.table.clone(), view.events.clone()));
            (table, events, cx)
        }

        #[cfg(feature = "test-support")]
        fn click_row(cx: &mut VisualTestContext, row_ix: usize, modifiers: Modifiers) {
            let center = cx
                .update(|window, _| {
                    gpui_base::test_support::find(window, &[], &("row", row_ix).into())
                })
                .expect("the row is painted")
                .bounds()
                .center();
            cx.simulate_click(center, modifiers);
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        fn act(
            cx: &mut VisualTestContext,
            table: &Entity<TableState<SelectDelegate>>,
            f: impl FnOnce(
                &mut TableState<SelectDelegate>,
                &mut Window,
                &mut Context<TableState<SelectDelegate>>,
            ),
        ) -> Vec<usize> {
            cx.update(|window, cx| table.update(cx, |table, cx| f(table, window, cx)));
            table.read_with(cx, |table, cx| table.selected_rows(cx))
        }

        #[cfg(feature = "test-support")]
        #[gpui::test]
        fn modifier_clicks_toggle_and_extend_rows(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, SelectDelegate::new(8, false), true);
            let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
            let selected = |cx: &mut VisualTestContext| {
                table.read_with(cx, |table, cx| table.selected_rows(cx))
            };

            click_row(cx, 1, Modifiers::default());
            assert_eq!(selected(cx), vec![1]);
            click_row(cx, 3, secondary);
            assert_eq!(selected(cx), vec![1, 3]);
            click_row(cx, 5, Modifiers::shift());
            assert_eq!(selected(cx), vec![3, 4, 5], "Shift replaces with the range");
            let secondary_shift = Modifiers {
                shift: true,
                ..secondary
            };
            click_row(cx, 0, secondary);
            click_row(cx, 1, secondary_shift);
            assert_eq!(selected(cx), vec![0, 1, 3, 4, 5], "secondary+Shift adds");
            click_row(cx, 0, secondary);
            assert_eq!(selected(cx), vec![1, 3, 4, 5]);
            table.read_with(cx, |table, cx| {
                assert_eq!(table.selected_row(), None, "the lead was removed");
                assert!(table.is_row_selected(4, cx));
                assert_eq!(table.selected_row_count(cx), 4);
            });

            click_row(cx, 6, Modifiers::default());
            assert_eq!(selected(cx), vec![6]);
            assert_eq!(
                table.read_with(cx, |table, _| table.selected_row()),
                Some(6)
            );
        }

        #[gpui::test]
        fn shift_keys_extend_from_the_anchor_and_escape_clears(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, SelectDelegate::new(20, false), true);

            act(cx, &table, |table, _, cx| table.set_selected_row(5, cx));
            assert_eq!(
                act(cx, &table, |table, window, cx| {
                    table.action_extend_down(&ExtendSelectionDown, window, cx);
                    table.action_extend_down(&ExtendSelectionDown, window, cx);
                }),
                vec![5, 6, 7]
            );
            assert_eq!(
                act(cx, &table, |table, window, cx| {
                    table.action_extend_up(&ExtendSelectionUp, window, cx);
                    table.action_extend_up(&ExtendSelectionUp, window, cx);
                    table.action_extend_up(&ExtendSelectionUp, window, cx);
                }),
                vec![4, 5],
                "the range turns over the anchor"
            );
            assert_eq!(
                act(cx, &table, |table, window, cx| {
                    table.action_extend_to_first(&ExtendSelectionToFirst, window, cx)
                }),
                (0..=5).collect::<Vec<_>>()
            );
            assert_eq!(
                act(cx, &table, |table, window, cx| {
                    table.action_extend_to_last(&ExtendSelectionToLast, window, cx)
                }),
                (5..20).collect::<Vec<_>>()
            );
            assert_eq!(
                act(cx, &table, |table, window, cx| {
                    table.action_select_prev(&SelectUp, window, cx)
                }),
                vec![18],
                "a plain arrow selects only the next row"
            );
            assert_eq!(
                act(cx, &table, |table, window, cx| {
                    table.action_select_all(&SelectAll, window, cx)
                }),
                (0..20).collect::<Vec<_>>()
            );
            assert_eq!(
                act(cx, &table, |table, window, cx| table
                    .action_cancel(&Cancel, window, cx)),
                Vec::<usize>::new()
            );
            assert_eq!(
                table.read_with(cx, |table, cx| table.selected_row_count(cx)),
                0
            );
        }

        #[gpui::test]
        fn filtered_rows_keep_their_selection_but_are_not_counted(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, SelectDelegate::new(10, true), true);
            let count = |cx: &mut VisualTestContext| {
                table.read_with(cx, |table, cx| table.selected_row_count(cx))
            };
            act(cx, &table, |table, window, cx| {
                table.action_select_all(&SelectAll, window, cx);
                for row_ix in [7, 8, 9] {
                    table.change_selection(row_ix, false, cx, |selection, rows| {
                        selection.toggle(row_ix, rows)
                    });
                }
            });
            assert_eq!(count(cx), 7);

            // A filter leaves four selected rows.
            let selected = act(cx, &table, |table, _, cx| {
                table.delegate_mut().ids = vec![0, 2, 4, 6];
                table.refresh(cx);
            });
            assert_eq!(selected, vec![0, 1, 2, 3]);
            assert_eq!(count(cx), 4);

            // Clearing it shows every earlier selection again.
            let selected = act(cx, &table, |table, _, cx| {
                table.delegate_mut().ids = (0..10).collect();
                table.refresh(cx);
            });
            assert_eq!(selected, (0..7).collect::<Vec<_>>());
            assert_eq!(count(cx), 7);

            // Deleting selected rows takes them out of the count.
            act(cx, &table, |table, _, cx| {
                table.delegate_mut().ids = vec![7, 8, 9];
                table.refresh(cx);
            });
            assert_eq!(count(cx), 0);
        }

        #[gpui::test]
        fn clearing_the_rows_selects_no_row(cx: &mut TestAppContext) {
            let (table, events, cx) = open_table(cx, SelectDelegate::new(10, false), true);
            let select_rows = Rc::new(Cell::new(0));
            cx.update(|_, cx| {
                let select_rows = select_rows.clone();
                cx.subscribe(&table, move |_, event: &TableEvent, _| {
                    if matches!(event, TableEvent::SelectRow(_)) {
                        select_rows.set(select_rows.get() + 1);
                    }
                })
                .detach();
            });
            act(cx, &table, |table, _, cx| {
                table.set_selected_rows([2, 4], cx)
            });
            assert_eq!(select_rows.get(), 1);
            let selected = act(cx, &table, |table, _, cx| table.set_selected_rows([], cx));
            assert!(selected.is_empty());
            assert_eq!(select_rows.get(), 1, "nothing is selected");
            assert_eq!(events.get(), 2);
            assert_eq!(table.read_with(cx, |table, _| table.selected_row()), None);
        }

        #[gpui::test]
        fn keyed_rows_keep_their_selection_through_sorting(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, SelectDelegate::new(6, true), true);

            act(cx, &table, |table, _, cx| {
                table.set_selected_rows([1, 2, 4], cx)
            });
            // Reverse the rows, as a sort would: ids 1, 2 and 4 move to rows
            // 4, 3 and 1.
            let selected = act(cx, &table, |table, _, cx| {
                table.delegate_mut().ids.reverse();
                table.refresh(cx);
            });
            assert_eq!(selected, vec![1, 3, 4]);
            table.read_with(cx, |table, cx| {
                assert_eq!(table.selected_row(), Some(1), "the lead follows id 4");
                assert!(table.is_row_selected(3, cx));
                assert!(!table.is_row_selected(2, cx));
            });

            // Shift extends from the anchor, which followed id 1 to row 4.
            assert_eq!(
                act(cx, &table, |table, window, cx| {
                    table.action_extend_down(&ExtendSelectionDown, window, cx)
                }),
                vec![2, 3, 4]
            );

            // Unkeyed rows keep their positions instead.
            let (table, _, cx) = open_table(cx, SelectDelegate::new(6, false), true);
            act(cx, &table, |table, _, cx| {
                table.set_selected_rows([1, 2], cx)
            });
            let selected = act(cx, &table, |table, _, cx| {
                table.delegate_mut().ids.reverse();
                table.refresh(cx);
            });
            assert_eq!(selected, vec![1, 2]);
        }

        #[gpui::test]
        fn selection_events_fire_only_when_the_selection_changes(cx: &mut TestAppContext) {
            let (table, events, cx) = open_table(cx, SelectDelegate::new(10, false), true);

            act(cx, &table, |table, _, cx| {
                table.set_selected_row(0, cx);
                table.set_selected_row(0, cx);
            });
            assert_eq!(events.get(), 1, "selecting the selected row again");
            act(cx, &table, |table, window, cx| {
                table.action_select_prev(&SelectUp, window, cx);
            });
            assert_eq!(events.get(), 2, "Up from the first row loops to the last");
            act(cx, &table, |table, window, cx| {
                table.loop_selection = false;
                table.action_select_next(&SelectDown, window, cx);
                table.action_select_next(&SelectDown, window, cx);
            });
            assert_eq!(events.get(), 2, "Down on the last row without looping");
            act(cx, &table, |table, _, cx| {
                table.set_selected_rows([2, 3], cx);
                table.set_selected_rows([2, 3], cx);
            });
            assert_eq!(events.get(), 3);
            act(cx, &table, |table, window, cx| {
                table.action_select_all(&SelectAll, window, cx);
                table.action_select_all(&SelectAll, window, cx);
            });
            assert_eq!(events.get(), 4);
            act(cx, &table, |table, window, cx| {
                table.action_cancel(&Cancel, window, cx);
                table.clear_selection(cx);
            });
            assert_eq!(events.get(), 5);
        }

        #[gpui::test]
        fn select_all_on_a_million_rows_paints_only_visible_keys(cx: &mut TestAppContext) {
            const ROWS: usize = 1_000_000;
            let delegate = SelectDelegate::new(ROWS, true);
            let key_calls = delegate.key_calls.clone();
            let (table, _, cx) = open_table(cx, delegate, true);
            let draw = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| window.draw(cx).clear(cx));
            };

            act(cx, &table, |table, window, cx| {
                table.set_selected_row(0, cx);
                table.action_select_all(&SelectAll, window, cx);
            });
            assert_eq!(
                table.read_with(cx, |table, cx| table.selected_row_count(cx)),
                ROWS
            );

            key_calls.set(0);
            draw(cx);
            let visible = table.read_with(cx, |table, _| table.visible_range().rows().len());
            assert!(visible > 0);
            // One read per painted row, which includes the few rows painted
            // past the visible range, never a scan of the million rows.
            assert!(
                key_calls.get() <= visible * 2,
                "a frame read {} keys for {visible} visible rows",
                key_calls.get()
            );

            // Each Shift+Down step reads a bounded number of keys, however
            // long the range grows.
            cx.update(|window, cx| {
                table.update(cx, |table, cx| {
                    table.set_selected_row(0, cx);
                    key_calls.set(0);
                    for _ in 0..1000 {
                        table.action_extend_down(&ExtendSelectionDown, window, cx);
                    }
                })
            });
            assert!(
                key_calls.get() <= 1000 * 4,
                "1000 Shift+Down steps read {} keys",
                key_calls.get()
            );
            assert_eq!(
                table.read_with(cx, |table, cx| table.selected_row_count(cx)),
                1001
            );
        }

        #[gpui::test]
        fn single_selection_follows_its_row_by_key_without_events(cx: &mut TestAppContext) {
            let (table, selection_events, cx) =
                open_table(cx, SelectDelegate::new(10, true), false);
            let table_events = Rc::new(Cell::new(0));
            let _subscription = cx.update(|_, cx| {
                cx.subscribe(&table, {
                    let table_events = table_events.clone();
                    move |_, _: &TableEvent, _| table_events.set(table_events.get() + 1)
                })
            });
            let events = || (table_events.get(), selection_events.get());
            let reload = |cx: &mut VisualTestContext, ids: Vec<u64>| {
                act(cx, &table, |table, _, cx| {
                    table.delegate_mut().ids = ids;
                    table.refresh(cx);
                });
            };

            act(cx, &table, |table, _, cx| table.set_selected_row(3, cx));
            let emitted = events();

            reload(cx, (0..10).rev().collect());
            table.read_with(cx, |table, _| assert_eq!(table.selected_row(), Some(6)));

            reload(cx, vec![0, 1, 2, 4]);
            table.read_with(cx, |table, _| assert_eq!(table.selected_row(), None));

            reload(cx, vec![4, 3, 2]);
            table.read_with(cx, |table, _| assert_eq!(table.selected_row(), Some(1)));
            assert_eq!(events(), emitted, "following a row emits no event");
        }

        #[gpui::test]
        fn single_selection_reads_a_key_only_when_selecting_and_emits_no_selection_events(
            cx: &mut TestAppContext,
        ) {
            let delegate = SelectDelegate::new(10, true);
            let key_calls = delegate.key_calls.clone();
            let (table, events, cx) = open_table(cx, delegate, false);

            act(cx, &table, |table, window, cx| {
                table.set_selected_row(2, cx);
                table.action_select_next(&SelectDown, window, cx);
                table.focus_handle.focus(window, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let select_all = if cx.update(|_, cx| cx.platform_info().is_mac()) {
                "cmd-a"
            } else {
                "ctrl-a"
            };
            cx.simulate_keystrokes(&format!("shift-down {select_all}"));

            table.read_with(cx, |table, cx| {
                assert_eq!(table.selected_rows(cx), vec![3]);
                assert_eq!(table.selection(), TableSelection::Row(3));
                assert_eq!(table.selected_row_count(cx), 1);
            });
            assert_eq!(
                key_calls.get(),
                2,
                "a single selection reads one key per selection, none while painting"
            );
            assert_eq!(events.get(), 0);

            act(cx, &table, |table, _, cx| {
                table.set_selected_rows([4, 7], cx)
            });
            assert_eq!(
                table.read_with(cx, |table, _| table.selected_row()),
                Some(7)
            );
        }
    }

    mod cell_ranges {
        use std::{cell::Cell, rc::Rc};

        use gpui::{
            Context, Entity, Modifiers, Render, ScrollDelta, ScrollEvent, TestAppContext,
            VisualTestContext, Window, div,
        };
        use gpui_base::{SelectableText, TextSelectionLayer};

        use super::*;
        use crate::{
            SelectionChange,
            table::{Column, DataTable},
        };

        /// Five columns, of which the second does not take part in selection.
        struct CellsDelegate {
            rows: usize,
            cols: usize,
            /// The number in the key of the first column.
            first_col: usize,
            /// Whether the first and the last column are fixed.
            has_fixed_cols: bool,
            has_draggable_content: bool,
            has_selectable_text: bool,
            input: Option<Entity<crate::input::InputState>>,
        }

        struct DraggedContent;

        impl Render for DraggedContent {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        impl TableDelegate for CellsDelegate {
            fn columns_count(&self, _: &App) -> usize {
                self.cols
            }
            fn rows_count(&self, _: &App) -> usize {
                self.rows
            }
            fn column(&self, col_ix: usize, _: &App) -> Column {
                Column::new(format!("col-{}", self.first_col + col_ix), "")
                    .width(60.)
                    .selectable(col_ix != 1)
                    .when(self.has_fixed_cols && col_ix == 0, |column| {
                        column.fixed_left()
                    })
                    .when(self.has_fixed_cols && col_ix + 1 == self.cols, |column| {
                        column.fixed_right()
                    })
            }
            fn render_td(
                &mut self,
                row_ix: usize,
                col_ix: usize,
                _: &mut Window,
                _: &mut Context<TableState<Self>>,
            ) -> impl IntoElement {
                div()
                    .id("content")
                    .size_full()
                    .when_some(
                        self.input.as_ref().filter(|_| (row_ix, col_ix) == (1, 2)),
                        |cell, input| cell.child(crate::input::Input::new(input)),
                    )
                    .when(self.has_draggable_content, |this| {
                        this.on_drag((), |_, _, _, cx| cx.new(|_| DraggedContent))
                    })
                    .when(self.has_selectable_text, |this| {
                        this.child(SelectableText::new("text", "cell"))
                    })
            }
            fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
                match (row_ix, col_ix) {
                    (0, 3) => String::new(),
                    (4, 2) => "say \"hi\"".into(),
                    (4, 3) => "\"a\"\tb\nc".into(),
                    _ => format!("{row_ix}.{col_ix}"),
                }
            }
        }

        struct CellsTable {
            table: Entity<TableState<CellsDelegate>>,
            changes: Rc<Cell<usize>>,
            _subscription: gpui::Subscription,
        }

        impl Render for CellsTable {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .child(TextSelectionLayer)
                    .child(
                        div()
                            .w(px(400.))
                            .h(px(300.))
                            .child(DataTable::new(&self.table)),
                    )
                    .child(SelectableText::new("paragraph", "next to the table"))
            }
        }

        /// Opens a painted, focused table with the cell at row 2, column 2 selected,
        /// and returns it with a count of its selection change events.
        fn open_table(
            cx: &mut TestAppContext,
            multiple: bool,
        ) -> (
            Entity<TableState<CellsDelegate>>,
            Rc<Cell<usize>>,
            &mut VisualTestContext,
        ) {
            open_table_with(cx, 6, move |table| table.multiple(multiple))
        }

        fn open_table_with(
            cx: &mut TestAppContext,
            rows: usize,
            configure: impl FnOnce(TableState<CellsDelegate>) -> TableState<CellsDelegate> + 'static,
        ) -> (
            Entity<TableState<CellsDelegate>>,
            Rc<Cell<usize>>,
            &mut VisualTestContext,
        ) {
            cx.update(crate::init);
            let (view, cx) = cx.add_window_view(|window, cx| {
                let table = cx.new(|cx| {
                    let delegate = CellsDelegate {
                        rows,
                        cols: 5,
                        first_col: 0,
                        has_fixed_cols: false,
                        has_draggable_content: false,
                        has_selectable_text: false,
                        input: None,
                    };
                    configure(TableState::new(delegate, window, cx)).cell_selectable(true)
                });
                let changes = Rc::new(Cell::new(0));
                let selection_events = table.read(cx).selection_events().clone();
                let _subscription = cx.subscribe(&selection_events, {
                    let changes = changes.clone();
                    move |_, _, _: &SelectionChange, _| changes.set(changes.get() + 1)
                });
                CellsTable {
                    table,
                    changes,
                    _subscription,
                }
            });
            let (table, changes) =
                view.read_with(cx, |view, _| (view.table.clone(), view.changes.clone()));
            cx.update(|window, cx| {
                table.update(cx, |table, cx| {
                    table.set_selected_cell(2, 2, cx);
                    table.focus_handle.focus(window, cx);
                });
                window.draw(cx).clear(cx);
            });
            changes.set(0);
            (table, changes, cx)
        }

        #[track_caller]
        fn check(
            cx: &mut VisualTestContext,
            table: &Entity<TableState<CellsDelegate>>,
            rows: Range<usize>,
            cols: Range<usize>,
            lead: (usize, usize),
        ) {
            table.read_with(cx, |table, _| {
                assert_eq!(table.selected_cells(), Some((rows, cols)));
                assert_eq!(table.selected_cell(), Some(lead));
                assert_eq!(table.selection(), TableSelection::Cell(lead.0, lead.1));
            });
        }

        /// The middle of a cell in view.
        fn center(
            cx: &VisualTestContext,
            table: &Entity<TableState<CellsDelegate>>,
            (row_ix, col_ix): (usize, usize),
        ) -> Point<Pixels> {
            table.read_with(cx, |table, cx| {
                let body = table.bounds.top() + table.header_band_height();
                let row_height = table.options.size.table_row_height();
                let handle = table.vertical_scroll_handle.0.borrow().base_handle.clone();
                let scrolled = if row_ix < table.frozen_row_count(cx) {
                    px(0.)
                } else {
                    -handle.offset().y
                };
                point(
                    table.col_groups[col_ix].bounds.center().x,
                    body + row_height * (row_ix as f32 + 0.5) - scrolled,
                )
            })
        }

        /// Presses in the first of `cells` and drags to the others, without a release.
        fn drag(
            cx: &mut VisualTestContext,
            table: &Entity<TableState<CellsDelegate>>,
            cells: &[(usize, usize)],
        ) {
            let start = center(cx, table, cells[0]);
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            for cell in &cells[1..] {
                let position = center(cx, table, *cell);
                cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
            }
        }

        fn release(
            cx: &mut VisualTestContext,
            table: &Entity<TableState<CellsDelegate>>,
            cell: (usize, usize),
        ) {
            let position = center(cx, table, cell);
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
            table.read_with(cx, |table, _| assert!(table.cell_drag.is_none()));
        }

        #[gpui::test]
        fn a_drag_selects_from_the_pressed_cell(cx: &mut TestAppContext) {
            let (table, changes, cx) = open_table(cx, true);

            drag(cx, &table, &[(1, 2), (2, 3), (3, 4)]);
            check(cx, &table, 1..4, 2..5, (3, 4));
            assert_eq!(changes.get(), 2);
            release(cx, &table, (3, 4));
            check(cx, &table, 1..4, 2..5, (3, 4));
            // Over the anchor, to a column that is not selectable.
            drag(cx, &table, &[(3, 3), (1, 1)]);
            check(cx, &table, 1..4, 2..4, (1, 2));
            release(cx, &table, (1, 1));
            check(cx, &table, 1..4, 2..4, (1, 2));
            // The pointer is free again.
            let position = center(cx, &table, (5, 4));
            cx.simulate_mouse_move(position, None, Modifiers::default());
            check(cx, &table, 1..4, 2..4, (1, 2));

            cx.simulate_keystrokes("shift-down");
            check(cx, &table, 2..4, 2..4, (2, 2));

            // The release in the pressed row does not select the row.
            drag(cx, &table, &[(5, 4), (5, 2)]);
            release(cx, &table, (5, 2));
            check(cx, &table, 5..6, 2..5, (5, 2));
        }

        #[gpui::test]
        fn a_drag_inside_one_cell_is_a_click(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let start = center(cx, &table, (4, 3));
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            let moved = start + point(px(3.), px(3.));
            cx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::default());
            check(cx, &table, 2..3, 2..3, (2, 2));
            release(cx, &table, (4, 3));
            check(cx, &table, 4..5, 3..4, (4, 3));
        }

        #[gpui::test]
        fn a_drag_back_to_the_pressed_cell_selects_it_alone(cx: &mut TestAppContext) {
            // Without a row header, a click on the selected cell selects its row.
            let (table, _, cx) =
                open_table_with(cx, 6, |table| table.multiple(true).row_header(false));
            drag(cx, &table, &[(2, 2), (3, 3), (2, 2)]);
            release(cx, &table, (2, 2));
            check(cx, &table, 2..3, 2..3, (2, 2));
        }

        #[gpui::test]
        fn a_drag_past_the_edge_scrolls(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table_with(cx, 200, |table| table.multiple(true));
            drag(cx, &table, &[(1, 2), (3, 3)]);
            let below = table.read_with(cx, |table, _| {
                table.bounds.bottom_right() + point(px(50.), px(50.))
            });
            cx.simulate_mouse_move(below, MouseButton::Left, Modifiers::default());
            for _ in 0..20 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            let (rows, cols) = table.read_with(cx, |table, _| table.selected_cells().unwrap());
            assert_eq!((rows.start, cols), (1, 2..5));
            assert!(rows.end > 15, "{rows:?}");

            // The release stops it.
            cx.simulate_mouse_up(below, MouseButton::Left, Modifiers::default());
            for _ in 0..5 {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            let after = table.read_with(cx, |table, _| table.selected_cells().unwrap());
            assert_eq!(after.0, rows);
        }

        #[gpui::test]
        fn a_drag_reaches_frozen_rows_once_the_others_are_at_the_top(cx: &mut TestAppContext) {
            let (table, _, cx) =
                open_table_with(cx, 200, |table| table.multiple(true).frozen_rows(2));
            drag(cx, &table, &[(4, 2), (1, 3)]);
            check(cx, &table, 1..5, 2..4, (1, 3));
            release(cx, &table, (1, 3));

            table.update(cx, |table, cx| {
                let handle = table.vertical_scroll_handle.0.borrow().base_handle.clone();
                handle.set_offset(point(px(0.), table.options.size.table_row_height() * -50.));
                cx.notify();
            });
            cx.run_until_parked();
            drag(cx, &table, &[(54, 2), (1, 3)]);
            check(cx, &table, 52..55, 2..4, (52, 3));
            release(cx, &table, (1, 3));
            // From a frozen row, the others are the ones that wait.
            drag(cx, &table, &[(0, 2), (1, 3)]);
            check(cx, &table, 0..2, 2..4, (1, 3));
        }

        /// Opens a table whose first and last column are fixed, with more columns
        /// between them than fit.
        fn open_fixed_table(
            cx: &mut TestAppContext,
        ) -> (Entity<TableState<CellsDelegate>>, &mut VisualTestContext) {
            let (table, _, cx) =
                open_table_with(cx, 200, |table| table.multiple(true).frozen_rows(2));
            table.update(cx, |table, cx| {
                let delegate = table.delegate_mut();
                (delegate.cols, delegate.has_fixed_cols) = (12, true);
                table.refresh(cx);
                cx.notify();
            });
            cx.run_until_parked();
            (table, cx)
        }

        /// Scrolls to `x` and `y` of the way, from 0 to 1.
        fn scroll_to(
            cx: &mut VisualTestContext,
            table: &Entity<TableState<CellsDelegate>>,
            x: f32,
            y: f32,
        ) {
            table.update(cx, |table, cx| {
                let handle = &table.horizontal_scroll_handle;
                assert!(handle.max_offset().x > px(100.));
                handle.set_offset(point(-handle.max_offset().x * x, px(0.)));
                let handle = table.vertical_scroll_handle.0.borrow().base_handle.clone();
                handle.set_offset(point(px(0.), -handle.max_offset().y * y));
                cx.notify();
            });
            cx.run_until_parked();
        }

        fn wait_for_scroll(cx: &mut VisualTestContext, frames: usize) {
            for _ in 0..frames {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
        }

        fn offsets(
            cx: &VisualTestContext,
            table: &Entity<TableState<CellsDelegate>>,
        ) -> (Pixels, Pixels) {
            table.read_with(cx, |table, _| {
                let rows = table.vertical_scroll_handle.0.borrow().base_handle.offset();
                (table.horizontal_scroll_handle.offset().x, rows.y)
            })
        }

        #[gpui::test]
        fn a_drag_reaches_the_fixed_columns_of_the_other_side(cx: &mut TestAppContext) {
            let (table, cx) = open_fixed_table(cx);
            // The columns between them scroll by first.
            drag(cx, &table, &[(0, 0), (1, 11)]);
            let (_, cols) = table.read_with(cx, |table, _| table.selected_cells().unwrap());
            assert!(cols.start == 0 && cols.end < 11, "{cols:?}");
            wait_for_scroll(cx, 40);
            check(cx, &table, 0..2, 0..12, (1, 11));
            release(cx, &table, (1, 11));

            drag(cx, &table, &[(0, 11), (1, 0)]);
            wait_for_scroll(cx, 40);
            check(cx, &table, 0..2, 0..12, (1, 0));
        }

        #[gpui::test]
        fn a_drag_within_fixed_cells_does_not_scroll(cx: &mut TestAppContext) {
            let (table, cx) = open_fixed_table(cx);
            scroll_to(cx, &table, 0.5, 0.5);
            let before = offsets(cx, &table);
            for cells in [[(0, 0), (1, 0)], [(1, 11), (0, 11)]] {
                drag(cx, &table, &cells);
                wait_for_scroll(cx, 5);
                assert_eq!(offsets(cx, &table), before, "{cells:?}");
                release(cx, &table, cells[1]);
            }

            // A click that shakes is no drag, wherever it is.
            let start = center(cx, &table, (0, 0));
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            let moved = start + point(px(3.), px(3.));
            cx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::default());
            wait_for_scroll(cx, 5);
            assert_eq!(offsets(cx, &table), before);
        }

        /// Drags from `start` along the edge there, then `inwards` and past the edge.
        fn check_drag_along_edge(
            cx: &mut VisualTestContext,
            table: &Entity<TableState<CellsDelegate>>,
            start: Point<Pixels>,
            along: Point<Pixels>,
            inwards: Point<Pixels>,
        ) {
            let before = offsets(cx, table);
            let drag_to = |cx: &mut VisualTestContext, position| {
                cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
                wait_for_scroll(cx, 3);
                offsets(cx, table)
            };
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            assert_eq!(drag_to(cx, start + along), before);
            let (rows, cols) = table.read_with(cx, |table, _| table.selected_cells().unwrap());
            assert_eq!(rows.len() * cols.len(), 2, "{rows:?} {cols:?}");
            assert_eq!(drag_to(cx, start + inwards), before);
            let past = drag_to(cx, start - inwards * 0.5);
            assert_ne!(past, before);
            // The pressed row or column is elsewhere now, and the edge scrolls.
            assert_ne!(drag_to(cx, start), past);
            cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
        }

        #[gpui::test]
        fn a_drag_along_the_first_or_last_row_does_not_scroll(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table_with(cx, 200, |table| table.multiple(true));
            for at_end in [false, true] {
                let (edge, inwards) = table.update(cx, |table, cx| {
                    let row_height = table.options.size.table_row_height();
                    let handle = table.vertical_scroll_handle.0.borrow().base_handle.clone();
                    let rows = handle.bounds();
                    // A whole row is at the edge.
                    let (gap, edge, inwards) = if at_end {
                        (rows.size.height, rows.bottom() - px(6.), -row_height)
                    } else {
                        (px(0.), rows.top() + px(6.), row_height)
                    };
                    handle.set_offset(point(px(0.), gap - row_height * 50.));
                    cx.notify();
                    (edge, inwards)
                });
                cx.run_until_parked();
                let start = point(center(cx, &table, (0, 2)).x, edge);
                let (along, inwards) = (point(px(60.), px(0.)), point(px(0.), inwards));
                check_drag_along_edge(cx, &table, start, along, inwards);
            }
        }

        #[gpui::test]
        fn a_drag_along_the_first_or_last_column_does_not_scroll(cx: &mut TestAppContext) {
            let (table, cx) = open_fixed_table(cx);
            for at_end in [false, true] {
                scroll_to(cx, &table, 0., 0.5);
                let (start, row_height, inwards) = table.update(cx, |table, cx| {
                    let handle = &table.horizontal_scroll_handle;
                    let cols = handle.bounds();
                    // There is a gap between the last column and the fixed one.
                    let (gap, edge, inwards) = if at_end {
                        (cols.size.width, cols.right() - px(14.), px(-60.))
                    } else {
                        (px(0.), cols.left() + px(6.), px(60.))
                    };
                    handle.set_offset(point(gap - px(300.), px(0.)));
                    cx.notify();
                    let rows = table.vertical_scroll_handle.0.borrow().base_handle.bounds();
                    let row_height = table.options.size.table_row_height();
                    (point(edge, rows.center().y), row_height, inwards)
                });
                cx.run_until_parked();
                let (along, inwards) = (point(px(0.), row_height), point(inwards, px(0.)));
                check_drag_along_edge(cx, &table, start, along, inwards);
            }
        }

        #[gpui::test]
        fn the_wheel_moves_a_drag_on(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table_with(cx, 200, |table| table.multiple(true));
            let row_height = table.read_with(cx, |table, _| table.options.size.table_row_height());
            let wheel = |rows: f32, cell, cx: &mut VisualTestContext| {
                let position = center(cx, &table, cell);
                cx.simulate_event(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), row_height * -rows)),
                    ..Default::default()
                });
                cx.run_until_parked();
            };
            drag(cx, &table, &[(1, 2), (3, 3)]);
            wheel(4., (3, 3), cx);
            check(cx, &table, 1..8, 2..4, (7, 3));
            wheel(-2., (7, 3), cx);
            check(cx, &table, 1..6, 2..4, (5, 3));
            release(cx, &table, (5, 3));
            // Not after the release.
            wheel(2., (5, 3), cx);
            check(cx, &table, 1..6, 2..4, (5, 3));

            // Nor when the press belongs to the content.
            drag(cx, &table, &[(6, 2)]);
            cx.update(|window, cx| cx.focus_handle().focus(window, cx));
            wheel(2., (6, 2), cx);
            check(cx, &table, 1..6, 2..4, (5, 3));
        }

        fn selected_text(cx: &mut VisualTestContext) -> String {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                gpui_base::TextSelection::selected_text(window, cx)
            })
        }

        #[gpui::test]
        fn a_drag_selects_either_cells_or_text(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table_with(cx, 200, |table| table.multiple(true));
            table.update(cx, |table, cx| {
                table.delegate_mut().has_selectable_text = true;
                cx.notify();
            });
            cx.run_until_parked();
            let press = |cx: &mut VisualTestContext, cell| {
                // From the start of the text to its end.
                let start = center(cx, &table, cell) - point(px(20.), px(8.));
                cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
                let end = start + point(px(40.), px(0.));
                cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
            };
            let paragraph = table.read_with(cx, |table, _| {
                table.bounds.bottom_left() + point(px(60.), px(12.))
            });

            // Within one cell it is the text.
            press(cx, (1, 2));
            assert!("cell".ends_with(&selected_text(cx)) && !selected_text(cx).is_empty());
            check(cx, &table, 2..3, 2..3, (2, 2));
            // From the next one on it is the cells, also back and past the table.
            for (cell, rows, cols) in [
                ((3, 3), 1..4, 2..4),
                ((1, 2), 1..2, 2..3),
                ((2, 3), 1..3, 2..4),
            ] {
                let position = center(cx, &table, cell);
                cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
                assert_eq!(selected_text(cx), "", "{cell:?}");
                check(cx, &table, rows, cols, cell);
            }
            cx.simulate_mouse_move(paragraph, MouseButton::Left, Modifiers::default());
            assert_eq!(selected_text(cx), "");
            cx.simulate_mouse_up(paragraph, MouseButton::Left, Modifiers::default());
            assert_eq!(selected_text(cx), "");

            // The next cell can also come to the pointer.
            table.update(cx, |table, cx| {
                table.clear_selection(cx);
                table.scroll_to_row(0, cx);
            });
            cx.run_until_parked();
            press(cx, (1, 2));
            assert_ne!(selected_text(cx), "");
            let position = center(cx, &table, (1, 2));
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Lines(point(0., -3.)),
                ..Default::default()
            });
            assert_eq!(selected_text(cx), "");
            let rows = table.read_with(cx, |table, _| table.selected_cells().unwrap().0);
            assert!(rows.start == 1 && rows.len() > 1, "{rows:?}");
        }

        #[gpui::test]
        fn a_shift_click_selects_either_cells_or_text(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table_with(cx, 200, |table| table.multiple(true));
            table.update(cx, |table, cx| {
                table.delegate_mut().has_selectable_text = true;
                cx.notify();
            });
            cx.run_until_parked();
            let start = center(cx, &table, (1, 2)) - point(px(20.), px(8.));
            cx.simulate_click(start, Modifiers::default());
            // In the selected cell it extends the text, in another one the range.
            cx.simulate_click(start + point(px(40.), px(0.)), Modifiers::shift());
            assert_ne!(selected_text(cx), "");
            check(cx, &table, 1..2, 2..3, (1, 2));
            let position = center(cx, &table, (3, 3));
            cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::shift());
            assert_eq!(selected_text(cx), "");
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::shift());
            check(cx, &table, 1..4, 2..4, (3, 3));
            assert_eq!(selected_text(cx), "");
        }

        #[gpui::test]
        fn a_drag_goes_on_with_the_rows_that_are_left(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let resize = |rows, cx: &mut VisualTestContext| {
                table.update(cx, |table, cx| {
                    table.delegate_mut().rows = rows;
                    table.refresh(cx);
                    cx.notify();
                });
                cx.run_until_parked();
            };
            let move_to = |cell, cx: &mut VisualTestContext| {
                let position = center(cx, &table, cell);
                cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
            };

            // The pressed cell goes away, but not the whole range.
            drag(cx, &table, &[(5, 4), (1, 2)]);
            resize(3, cx);
            check(cx, &table, 1..3, 2..5, (1, 2));
            move_to((0, 3), cx);
            check(cx, &table, 0..3, 3..5, (0, 3));
            release(cx, &table, (0, 3));

            // Nothing of the range is left, or of the cell before the first move.
            for cells in [&[(4, 2), (5, 3)][..], &[(4, 2)]] {
                resize(6, cx);
                table.update(cx, |table, cx| table.clear_selection(cx));
                drag(cx, &table, cells);
                resize(3, cx);
                move_to((1, 3), cx);
                table.read_with(cx, |table, _| assert_eq!(table.selected_cells(), None));
                cx.simulate_mouse_up(
                    point(px(0.), px(0.)),
                    MouseButton::Left,
                    Modifiers::default(),
                );
            }
        }

        /// New data may have fewer columns than the table had when the drag of
        /// a column, or of its edge, started.
        #[gpui::test]
        fn a_header_drag_outlives_its_column(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let header_y = table.read_with(cx, |table, _| {
                table.bounds.top() + table.header_band_height() / 2.
            });
            let bounds = |cx: &VisualTestContext, col_ix: usize| {
                table.read_with(cx, |table, _| table.col_groups[col_ix].bounds)
            };
            let set_columns = |cx: &mut VisualTestContext, cols| {
                table.update(cx, |table, cx| {
                    table.delegate_mut().cols = cols;
                    table.refresh(cx);
                });
                cx.run_until_parked();
            };
            let press = |cx: &mut VisualTestContext, x: Pixels| {
                let position = point(x, header_y);
                cx.simulate_mouse_move(position, None, Modifiers::default());
                cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
            };
            let move_to = |cx: &mut VisualTestContext, x: Pixels| {
                let position = point(x, header_y);
                cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
            };
            let release = |cx: &mut VisualTestContext, x: Pixels| {
                let position = point(x, header_y);
                cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
            };

            // The edge of the fourth column.
            let edge = bounds(cx, 3).right() - px(1.);
            let width = bounds(cx, 3).size.width;
            press(cx, edge);
            move_to(cx, edge - px(5.));
            move_to(cx, edge - px(10.));
            assert_eq!(bounds(cx, 3).size.width, width - px(10.));
            set_columns(cx, 2);
            move_to(cx, edge - px(20.));
            release(cx, edge - px(20.));
            table.read_with(cx, |table, _| assert_eq!(table.col_groups.len(), 2));

            // The fourth column itself, over the gap before the first.
            set_columns(cx, 5);
            let start = bounds(cx, 3).center().x;
            let first = bounds(cx, 0).left() + px(5.);
            press(cx, start);
            move_to(cx, start - px(10.));
            move_to(cx, first);
            table.read_with(cx, |table, _| assert_eq!(table.col_drag_gap, Some(0)));
            set_columns(cx, 2);
            release(cx, first);
            table.read_with(cx, |table, _| assert_eq!(table.col_groups.len(), 2));

            // The first column goes away, so the dragged one has a new index.
            let drop_first = |cx: &mut VisualTestContext| {
                table.update(cx, |table, cx| {
                    table.delegate_mut().first_col = 1;
                    table.delegate_mut().cols = 4;
                    table.refresh(cx);
                });
                cx.run_until_parked();
            };
            let restore = |cx: &mut VisualTestContext| {
                table.update(cx, |table, _| table.delegate_mut().first_col = 0);
                set_columns(cx, 5);
            };
            restore(cx);
            let edge = bounds(cx, 1).right() - px(1.);
            press(cx, edge);
            move_to(cx, edge - px(5.));
            drop_first(cx);
            let width = bounds(cx, 1).size.width;
            move_to(cx, edge - px(10.));
            release(cx, edge - px(10.));
            assert_eq!(bounds(cx, 1).size.width, width, "another column");

            restore(cx);
            press(cx, start);
            move_to(cx, start - px(10.));
            move_to(cx, first);
            drop_first(cx);
            release(cx, first);
            table.read_with(cx, |table, _| {
                let keys = table.col_groups.iter().map(|group| &group.column.key);
                assert_eq!(
                    keys.collect::<Vec<_>>(),
                    ["col-1", "col-2", "col-3", "col-4"]
                );
            });
        }

        #[gpui::test]
        fn escape_ends_a_drag(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            drag(cx, &table, &[(5, 4), (5, 2)]);
            cx.simulate_keystrokes("escape");
            let position = center(cx, &table, (5, 3));
            cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
            table.read_with(cx, |table, _| assert_eq!(table.selected_cells(), None));
            // The release in the pressed row is still no click.
            release(cx, &table, (5, 3));
            table.read_with(cx, |table, _| {
                assert_eq!(table.selection(), TableSelection::None);
            });
        }

        #[gpui::test]
        fn a_drag_of_the_content_selects_nothing(cx: &mut TestAppContext) {
            let (table, changes, cx) = open_table(cx, true);
            table.update(cx, |table, cx| {
                table.delegate_mut().has_draggable_content = true;
                cx.notify();
            });
            cx.run_until_parked();
            drag(cx, &table, &[(1, 2), (3, 3), (4, 4)]);
            assert!(cx.update(|_, cx| cx.has_active_drag()));
            check(cx, &table, 2..3, 2..3, (2, 2));
            assert_eq!(changes.get(), 0);
        }

        #[gpui::test]
        fn a_press_that_belongs_to_the_content_selects_nothing(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            drag(cx, &table, &[(1, 2)]);
            // As an input in the cell does.
            cx.update(|window, cx| cx.focus_handle().focus(window, cx));
            let position = center(cx, &table, (3, 3));
            cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
            check(cx, &table, 2..3, 2..3, (2, 2));
        }

        #[gpui::test]
        fn a_single_selection_has_no_drag(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, false);
            drag(cx, &table, &[(1, 2), (3, 3)]);
            check(cx, &table, 2..3, 2..3, (2, 2));
            release(cx, &table, (3, 3));
            check(cx, &table, 2..3, 2..3, (2, 2));
        }

        #[gpui::test]
        fn copies_the_range_as_tab_separated_text(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let copied = |cx: &mut VisualTestContext| {
                cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
                cx.dispatch_action(Copy);
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap()
            };

            assert_eq!(copied(cx), "2.2");
            // The column that opts out is not in the text either.
            cx.simulate_keystrokes("shift-down shift-left");
            assert_eq!(copied(cx), "2.0\t2.2\n3.0\t3.2");
            table.update(cx, |table, cx| {
                table.set_selected_cell(4, 2, cx);
                table.extend_cells(4, 3, cx);
            });
            assert_eq!(copied(cx), "say \"hi\"\t\"\"\"a\"\"\tb\nc\"");

            // An empty cell in the range keeps its place, and alone it is not copied.
            table.update(cx, |table, cx| {
                table.set_selected_cell(0, 2, cx);
                table.extend_cells(0, 4, cx);
            });
            assert_eq!(copied(cx), "0.2\t\t0.4");
            table.update(cx, |table, cx| table.set_selected_cell(0, 3, cx));
            assert_eq!(copied(cx), "before");

            // Rows are left to the application.
            table.update(cx, |table, cx| table.set_selected_row(1, cx));
            assert_eq!(copied(cx), "before");
        }

        #[gpui::test]
        fn copies_only_the_rows_that_are_left(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            table.update(cx, |table, cx| {
                table.extend_cells(5, 2, cx);
                table.delegate.rows = 4;
                assert_eq!(table.selected_cells_text(cx).as_deref(), Some("2.2\n3.2"));
                table.delegate.rows = 1;
                assert_eq!(table.selected_cells_text(cx), None);
            });
        }

        #[gpui::test]
        fn disabling_cell_selection_leaves_copy_to_the_application(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            table.update(cx, |table, cx| {
                table.cell_selectable = false;
                table.set_selected_cell(2, 2, cx);
            });
            cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
            cx.dispatch_action(Copy);
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(text.as_deref(), Some("before"));
        }

        #[gpui::test]
        fn copy_in_a_cell_input_leaves_the_table_selection_alone(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let input =
                cx.update(|window, cx| cx.new(|cx| crate::input::InputState::new(window, cx)));
            table.update(cx, |table, cx| {
                table.delegate_mut().input = Some(input.clone());
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| input.update(cx, |state, cx| state.focus(window, cx)));
            cx.simulate_input("abc");
            assert_eq!(input.read_with(cx, |input, _| input.value()), "abc");
            cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
            cx.dispatch_action(Copy);
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(text.as_deref(), Some("before"));
        }

        #[gpui::test]
        fn a_single_selection_leaves_copying_to_the_application(cx: &mut TestAppContext) {
            let (_, _, cx) = open_table(cx, false);
            cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
            cx.dispatch_action(Copy);
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(text.as_deref(), Some("before"));
        }

        #[gpui::test]
        fn shift_keys_select_from_the_anchor(cx: &mut TestAppContext) {
            let (table, changes, cx) = open_table(cx, true);

            cx.simulate_keystrokes("shift-right shift-down");
            check(cx, &table, 2..4, 2..4, (3, 3));
            assert_eq!(changes.get(), 2);
            // The lead turns over the anchor, past the column that is not selectable.
            cx.simulate_keystrokes("shift-up shift-up shift-left shift-left");
            check(cx, &table, 1..3, 0..3, (1, 0));
            table.read_with(cx, |table, _| {
                assert!(table.is_cell_selected(2, 2));
                assert!(!table.is_cell_selected(2, 1), "column 1 opts out");
                assert!(!table.is_cell_selected(3, 2));
            });

            // Unlike without Shift, the ends do not wrap around.
            let before = changes.get();
            cx.simulate_keystrokes("shift-left");
            check(cx, &table, 1..3, 0..3, (1, 0));
            assert_eq!(changes.get(), before, "nothing changed");

            cx.simulate_keystrokes("shift-end shift-pagedown");
            check(cx, &table, 2..6, 2..5, (5, 4));
            cx.simulate_keystrokes("shift-home shift-pageup");
            check(cx, &table, 0..3, 0..3, (0, 0));

            // Without Shift the next cell is selected alone, from the lead.
            cx.simulate_keystrokes("down");
            check(cx, &table, 1..2, 0..1, (1, 0));
            cx.simulate_keystrokes("shift-down escape");
            table.read_with(cx, |table, _| assert_eq!(table.selected_cells(), None));
        }

        #[gpui::test]
        fn select_all_selects_every_cell_while_one_is_selected(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let select_all = if cx.update(|_, cx| cx.platform_info().is_mac()) {
                "cmd-a"
            } else {
                "ctrl-a"
            };
            cx.simulate_keystrokes(select_all);
            check(cx, &table, 0..6, 0..5, (5, 4));

            // Selecting rows drops the cells, and tells listeners once.
            table.update(cx, |table, cx| table.set_selected_row(1, cx));
            table.read_with(cx, |table, cx| {
                assert_eq!(table.selected_cells(), None);
                assert_eq!(table.selected_rows(cx), [1]);
            });
            cx.simulate_keystrokes(select_all);
            table.read_with(cx, |table, cx| assert_eq!(table.selected_row_count(cx), 6));
        }

        #[gpui::test]
        fn one_cell_at_a_time_without_multiple(cx: &mut TestAppContext) {
            let (table, changes, cx) = open_table(cx, false);
            cx.simulate_keystrokes("shift-down shift-right");
            check(cx, &table, 2..3, 2..3, (2, 2));
            assert_eq!(changes.get(), 0);
        }

        #[gpui::test]
        fn shift_to_the_side_goes_on_while_no_cell_is_selected(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let passed_on = Rc::new(Cell::new(0));
            cx.update(|_, cx| {
                let passed_on = passed_on.clone();
                cx.on_action(move |_: &ExtendSelectionRight, _| passed_on.set(passed_on.get() + 1));
            });

            table.update(cx, |table, cx| table.set_selected_row(1, cx));
            cx.simulate_keystrokes("shift-right");
            assert_eq!(passed_on.get(), 1);
            table.read_with(cx, |table, cx| assert_eq!(table.selected_rows(cx), [1]));

            table.update(cx, |table, cx| table.set_selected_cell(2, 2, cx));
            cx.simulate_keystrokes("shift-right");
            check(cx, &table, 2..3, 2..4, (2, 3));
            assert_eq!(passed_on.get(), 1);
        }

        #[gpui::test]
        fn a_range_loses_the_rows_and_columns_that_are_gone(cx: &mut TestAppContext) {
            let (table, changes, cx) = open_table(cx, true);
            let resize = |rows, cols, cx: &mut VisualTestContext| {
                changes.set(0);
                table.update(cx, |table, cx| {
                    let delegate = table.delegate_mut();
                    (delegate.rows, delegate.cols) = (rows, cols);
                    table.refresh(cx);
                });
                changes.get()
            };
            let select_all = |cx: &mut VisualTestContext| {
                table.update_in(cx, |table, window, cx| {
                    table.set_selected_cell(0, 0, cx);
                    table.action_select_all(&SelectAll, window, cx);
                });
            };

            select_all(cx);
            assert_eq!(resize(4, 5, cx), 1);
            check(cx, &table, 0..4, 0..5, (3, 4));
            assert_eq!(resize(4, 3, cx), 1);
            check(cx, &table, 0..4, 0..3, (3, 2));
            // The corner does not go to a column that is not selectable.
            select_all(cx);
            assert_eq!(resize(4, 2, cx), 1);
            check(cx, &table, 0..4, 0..1, (3, 0));
            resize(4, 3, cx);
            select_all(cx);
            // More rows and columns, and the same ones again, change nothing.
            assert_eq!(resize(6, 5, cx), 0);
            check(cx, &table, 0..4, 0..3, (3, 2));

            // The table also notices rows that are gone when it paints.
            changes.set(0);
            table.update(cx, |table, cx| {
                table.delegate_mut().rows = 2;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            check(cx, &table, 0..2, 0..3, (1, 2));
            assert_eq!(changes.get(), 1);
            resize(6, 5, cx);

            // Either corner can be the one that is gone.
            table.update(cx, |table, cx| {
                table.set_selected_cell(5, 4, cx);
                table.extend_cells(1, 2, cx);
            });
            assert_eq!(resize(3, 4, cx), 1);
            check(cx, &table, 1..3, 2..4, (1, 2));

            for (rows, cols) in [(1, 5), (6, 2), (0, 5), (6, 0)] {
                resize(6, 5, cx);
                table.update(cx, |table, cx| {
                    table.set_selected_cell(1, 2, cx);
                    table.extend_cells(3, 3, cx);
                });
                assert_eq!(resize(rows, cols, cx), 1, "{rows} rows, {cols} columns");
                table.read_with(cx, |table, _| {
                    assert_eq!(table.selected_cells(), None);
                    assert_eq!(table.selection(), TableSelection::None);
                });
            }
        }

        #[gpui::test]
        fn selecting_no_rows_drops_the_cells(cx: &mut TestAppContext) {
            let (table, changes, cx) = open_table(cx, true);
            table.update(cx, |table, cx| table.set_selected_rows([], cx));
            table.read_with(cx, |table, _| assert_eq!(table.selected_cells(), None));
            assert_eq!(changes.get(), 1);
            table.update(cx, |table, cx| table.set_selected_rows([], cx));
            assert_eq!(changes.get(), 1);
        }

        #[cfg(feature = "test-support")]
        #[gpui::test]
        fn shift_click_selects_a_range(cx: &mut TestAppContext) {
            let (table, _, cx) = open_table(cx, true);
            let click = |row_ix, col_ix, modifiers, cx: &mut VisualTestContext| {
                let center = cx
                    .update(|window, _| {
                        gpui_base::test_support::find(window, &[], &table_cell_id(row_ix, col_ix))
                    })
                    .expect("the cell is painted")
                    .bounds()
                    .center();
                cx.simulate_click(center, modifiers);
                cx.update(|window, cx| window.draw(cx).clear(cx));
            };

            click(4, 3, Modifiers::shift(), cx);
            check(cx, &table, 2..5, 2..4, (4, 3));
            click(1, 0, Modifiers::shift(), cx);
            check(cx, &table, 1..3, 0..3, (1, 0));
            click(3, 1, Modifiers::shift(), cx);
            check(cx, &table, 1..3, 0..3, (1, 0));

            // A click on the lead selects it alone before it can select its row.
            table.update(cx, |table, cx| {
                table.row_header = false;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            click(1, 0, Modifiers::default(), cx);
            check(cx, &table, 1..2, 0..1, (1, 0));
        }
    }
}
