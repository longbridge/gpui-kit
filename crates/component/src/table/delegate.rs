use std::ops::Range;

use gpui::{
    App, Background, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, Stateful, Styled as _, Window, div,
};

use crate::{
    ActiveTheme as _, Icon, IconName, SelectionKey, Size, h_flex,
    menu::PopupMenu,
    table::{Column, ColumnGroup, ColumnSort, TableState, loading::Loading},
};

/// A delegate trait for providing data and rendering for a table.
#[allow(unused)]
pub trait TableDelegate: Sized + 'static {
    /// Return the number of columns in the table.
    fn columns_count(&self, cx: &App) -> usize;

    /// Return the number of rows in the table.
    fn rows_count(&self, cx: &App) -> usize;

    /// Returns the table column at the given index.
    ///
    /// This only call on Table prepare or refresh.
    fn column(&self, col_ix: usize, cx: &App) -> Column;

    /// Perform sort on the column at the given index.
    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
    }

    /// Sort by these column keys in priority order, highest priority first.
    ///
    /// Called for tables using [`TableState::multi_sort`]. An empty slice
    /// restores the delegate's default order. The delegate owns the row data
    /// and decides how to compare it, or how to request sorted rows remotely.
    fn perform_multi_sort(
        &mut self,
        columns: &[(SharedString, ColumnSort)],
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
    }

    /// Return the width the content of column `col_ix` needs to be read
    /// whole, or `None` to leave the column as it is.
    ///
    /// Called when the column's resize handle is double-clicked. Measure the
    /// widest of the column's cells and its header as drawn; the table adds
    /// the cell padding, clamps the sum to the column's `min_width` and
    /// `max_width`, and emits [`TableEvent::ColumnWidthsChanged`]. A sortable
    /// column's header also holds the table's sort icon (a 0.75rem icon with
    /// 2 px of padding on each side), which a header measurement must count.
    ///
    /// This is called from inside the table's own update, so an
    /// implementation must not update the table's entity again.
    ///
    /// Returns `None` by default, so a double-click changes nothing.
    ///
    /// [`TableEvent::ColumnWidthsChanged`]: crate::table::TableEvent::ColumnWidthsChanged
    fn fit_column(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        None
    }

    /// Return whether column `col_ix` fills the width the other columns
    /// leave, such as a trailing path or description.
    ///
    /// The table then sets the column's width in place of [`Column::width`]:
    /// never less than its `min_width`, and with no upper limit, since
    /// `max_width` only limits a resize. Several such columns share the width
    /// evenly. A resized column keeps the width it was given until
    /// [`TableState::refresh`], and a fixed column always keeps its own.
    ///
    /// While a column fills, the table leaves out
    /// [`render_last_empty_col`](Self::render_last_empty_col), so the last
    /// column ends at the table's edge.
    ///
    /// Read together with [`column`](Self::column). To restore a width the
    /// user chose for such a column, return `false` for it as well as setting
    /// [`Column::width`]. Returns `false` by default.
    fn fill_column(&self, col_ix: usize, cx: &App) -> bool {
        false
    }

    /// Render the table head row.
    fn render_header(
        &mut self,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        div().id("header")
    }

    /// Return the group headers definitions (can be multi-level).
    ///
    /// By default, it returns None, meaning no group headers.
    fn group_headers(&self, cx: &App) -> Option<Vec<Vec<ColumnGroup>>> {
        None
    }

    /// Custom render for a group header cell.
    /// Receives the group label, the logical col_span, and the pixel width.
    fn render_group_th(
        &mut self,
        label: &SharedString,
        _col_span: usize,
        width: Pixels,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(label.clone())
    }

    /// Override the background of a column's entire header cell, including
    /// its padding, sort control and resize hit areas.
    ///
    /// Return `None` to inherit the header row's background.
    fn th_bg(&self, col_ix: usize, cx: &App) -> Option<Background> {
        None
    }

    /// Render the content of the header cell at the given column index.
    ///
    /// Defaults to the column name. For a fill across the entire cell, use
    /// [`th_bg`](Self::th_bg).
    fn render_th(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().w_full().child(self.column(col_ix, cx).name)
    }

    /// Render the row at the given row and column.
    ///
    /// Not include the table head row. Only called for rows below `rows_count`:
    /// a striped table paints the stripes below the last row itself and never
    /// asks for them.
    fn render_tr(
        &mut self,
        row_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        div().id(("row", row_ix))
    }

    /// Render the context menu for the row at the given row index.
    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        menu
    }

    /// Render cell at the given row and column.
    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement;

    /// Return the text a screen reader should read for the cell at the given
    /// row and column, usually the text [`render_td`](Self::render_td) draws.
    ///
    /// Plain text drawn by a cell is not exposed to assistive technology, so
    /// without this a cell is announced with no content. Returns `None` by
    /// default.
    fn cell_label(&self, row_ix: usize, col_ix: usize, cx: &App) -> Option<SharedString> {
        None
    }

    /// Return the name a screen reader should read for the row at the given
    /// index, such as when the row is selected and the table has focus.
    ///
    /// Defaults to the row's [`cell_label`](Self::cell_label)s, joined with
    /// commas, or `None` when none of its cells has a label. A name returned
    /// here replaces an `aria_label` set in [`render_tr`](Self::render_tr).
    fn row_label(&self, row_ix: usize, cx: &App) -> Option<SharedString> {
        let mut label = String::new();
        for text in (0..self.columns_count(cx))
            .filter_map(|col_ix| self.cell_label(row_ix, col_ix, cx))
            .filter(|text| !text.is_empty())
        {
            if !label.is_empty() {
                label.push_str(", ");
            }
            label.push_str(&text);
        }
        (!label.is_empty()).then(|| label.into())
    }

    /// Return a stable identity for the row at the given index, such as a
    /// database id, so a selection follows its rows through sorting,
    /// filtering and inserted rows.
    ///
    /// Rows filtered out keep their selection and show it again when the
    /// filter is cleared. Call [`TableState::refresh`] after the rows change.
    ///
    /// Return a key for every row or for none: whether the first row has one
    /// decides how the whole table is stored. Prefer `u64` ids; a key built
    /// from a position can match another row's position.
    ///
    /// A single selection reads the key of its row once, when it selects it, and
    /// scans the rows for that key after [`TableState::refresh`].
    ///
    /// Called once per visible row while painting a multiple selection, so it
    /// must be O(1) and must not allocate: never `format!` a key here.
    /// Returns `None` by default, which keeps the selection on row
    /// positions.
    fn row_key(&self, row_ix: usize, cx: &App) -> Option<SelectionKey> {
        None
    }

    /// Move the column at the given `col_ix` so that it ends up at the index `to_ix`.
    ///
    /// e.g.: `let col = self.columns.remove(col_ix); self.columns.insert(to_ix, col);`
    fn move_column(
        &mut self,
        col_ix: usize,
        to_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
    }

    /// Return a Element to show when table is empty.
    fn render_empty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        h_flex()
            .size_full()
            .justify_center()
            .text_color(cx.theme().muted_foreground.opacity(0.6))
            .child(Icon::new(IconName::Inbox).size_12())
            .into_any_element()
    }

    /// Return true to show the loading view.
    fn loading(&self, cx: &App) -> bool {
        false
    }

    /// Return a Element to show when table is loading, default is built-in Skeleton loading view.
    ///
    /// The size is the size of the Table.
    fn render_loading(
        &mut self,
        size: Size,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        Loading::new().size(size)
    }

    /// Return true to enable load more data when scrolling to the bottom.
    ///
    /// Default: false
    fn has_more(&self, cx: &App) -> bool {
        false
    }

    /// Returns a threshold value (n rows), of course, when scrolling to the bottom,
    /// the remaining number of rows triggers `load_more`.
    /// This should smaller than the total number of first load rows.
    ///
    /// Default: 20 rows
    fn load_more_threshold(&self) -> usize {
        20
    }

    /// Load more data when the table is scrolled to the bottom.
    ///
    /// This will performed in a background task.
    ///
    /// This is always called when the table is near the bottom,
    /// so you must check if there is more data to load or lock the loading state.
    fn load_more(&mut self, window: &mut Window, cx: &mut Context<TableState<Self>>) {}

    /// Render the last empty column, default to empty. Only a row of `rows_count` gets one, never a stripe below them.
    fn render_last_empty_col(
        &mut self,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        h_flex().w_3().h_full().flex_shrink_0()
    }

    /// Called when the visible range of the rows changed.
    ///
    /// The range uses table row indices and excludes frozen leading rows.
    /// It never ends past `rows_count`; a table whose rows drop to none
    /// reports `0..0`.
    ///
    /// NOTE: Make sure this method is fast, because it will be called frequently.
    ///
    /// This can used to handle some data update, to only update the visible rows.
    /// Please ensure that the data is updated in the background task.
    fn visible_rows_changed(
        &mut self,
        visible_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
    }

    /// Called when the visible range of the columns changed.
    ///
    /// NOTE: Make sure this method is fast, because it will be called frequently.
    ///
    /// This can used to handle some data update, to only update the visible rows.
    /// Please ensure that the data is updated in the background task.
    fn visible_columns_changed(
        &mut self,
        visible_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
    }

    /// Get the text representation of a cell for export purposes (e.g., CSV export)
    /// and for copying the selected cells.
    ///
    /// Returns an empty string by default. Implement this method to support both.
    /// The text should be formatted as it should appear in the exported data.
    fn cell_text(&self, row_ix: usize, col_ix: usize, cx: &App) -> String {
        String::new()
    }
}
