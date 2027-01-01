use std::time::Duration;
use std::{cell::Cell, ops::Range, rc::Rc};

use crate::actions::{
    Cancel, Confirm, ExtendSelectionDown, ExtendSelectionUp, SelectDown, SelectFirst, SelectLast,
    SelectPageDown, SelectPageUp, SelectUp,
};
use crate::input::{InputState, SelectAll};
use crate::list::cache::{ItemHeights, MeasuredEntrySize, RowEntry, RowsCache};
use crate::{
    ActiveTheme, IconName, Size,
    input::{Input, InputEvent},
    scroll::Scrollbar,
    v_flex,
};
use crate::{ElementExt as _, Icon, IndexPath, Selectable, SelectionKey, Sizable, StyledExt};
use crate::{VirtualListScrollHandle, list::ListDelegate, v_virtual_list};
use gpui::{
    App, AvailableSpace, ClickEvent, Context, DefiniteLength, EdgesRefinement, EventEmitter,
    ListSizingBehavior, Pixels, RenderOnce, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement, StyleRefinement, Subscription, TextStyle, px, size,
};
use gpui::{
    AppContext, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding,
    Length, MouseButton, ParentElement, Render, Styled, Task, Window, div, prelude::FluentBuilder,
};
use gpui_base::{SelectionEvents, SelectionModel, SelectionSource, TestSupportExt as _};
use rust_i18n::t;

pub(crate) fn init(cx: &mut App) {
    let context: Option<&str> = Some("List");
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, context),
        KeyBinding::new("enter", Confirm { secondary: false }, context),
        KeyBinding::new(
            if cx.platform_info().is_mac() {
                "cmd-enter"
            } else {
                "ctrl-enter"
            },
            Confirm { secondary: true },
            context,
        ),
        KeyBinding::new("up", SelectUp, context),
        KeyBinding::new("down", SelectDown, context),
        KeyBinding::new("home", SelectFirst, context),
        KeyBinding::new("end", SelectLast, context),
        KeyBinding::new("pageup", SelectPageUp, context),
        KeyBinding::new("pagedown", SelectPageDown, context),
        KeyBinding::new("shift-up", ExtendSelectionUp, context),
        KeyBinding::new("shift-down", ExtendSelectionDown, context),
        KeyBinding::new(
            if cx.platform_info().is_mac() {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            SelectAll,
            context,
        ),
    ]);
}

/// The items of a list across its sections, in display order, as rows of a
/// [`SelectionModel`].
struct ListRows<'a, D> {
    delegate: &'a D,
    /// The row after the last item of each section.
    ends: Vec<usize>,
    cx: &'a App,
}

impl<'a, D: ListDelegate> ListRows<'a, D> {
    fn new(delegate: &'a D, cx: &'a App) -> Self {
        let mut end = 0;
        let ends = (0..delegate.sections_count(cx).max(1))
            .map(|section| {
                end += delegate.items_count(section, cx);
                end
            })
            .collect();
        Self { delegate, ends, cx }
    }

    fn count(&self) -> usize {
        self.ends.last().copied().unwrap_or(0)
    }

    fn section_start(&self, section: usize) -> usize {
        section
            .checked_sub(1)
            .map_or(0, |section| self.ends[section])
    }

    fn row_of(&self, ix: IndexPath) -> Option<usize> {
        let end = *self.ends.get(ix.section)?;
        let row = self.section_start(ix.section) + ix.row;
        (row < end).then_some(row)
    }

    fn index_path(&self, row: usize) -> Option<IndexPath> {
        let section = self.ends.partition_point(|end| *end <= row);
        (section < self.ends.len()).then(|| {
            IndexPath::default()
                .section(section)
                .row(row - self.section_start(section))
        })
    }

    fn is_disabled(&self, row: usize) -> bool {
        self.index_path(row)
            .is_some_and(|ix| self.delegate.is_item_disabled(ix, self.cx))
    }

    /// The nearest enabled row after `row` (or before it), without wrapping.
    fn next_enabled(&self, row: Option<usize>, forward: bool) -> Option<usize> {
        match (row, forward) {
            (Some(row), true) => (row + 1..self.count()).find(|row| !self.is_disabled(*row)),
            (Some(row), false) => (0..row).rev().find(|row| !self.is_disabled(*row)),
            (None, _) => (0..self.count()).find(|row| !self.is_disabled(*row)),
        }
    }
}

impl<D: ListDelegate> SelectionSource for ListRows<'_, D> {
    fn row_count(&self) -> usize {
        self.count()
    }

    fn row_key(&self, row: usize) -> Option<SelectionKey> {
        self.delegate.item_key(self.index_path(row)?, self.cx)
    }
}

#[derive(Clone)]
pub enum ListEvent {
    /// Move to select item.
    Select(IndexPath),
    /// Click on item or pressed Enter.
    Confirm(IndexPath),
    /// Pressed ESC to deselect the item.
    Cancel,
}

struct ListOptions {
    scroll_bounce: Option<bool>,
    size: Size,
    scrollbar_visible: bool,
    search_placeholder: Option<SharedString>,
    max_height: Option<Length>,
    record_items_height: bool,
    hold_items_height: bool,
    paddings: EdgesRefinement<DefiniteLength>,
    /// Measure every item at this width instead of one for all of them.
    variable_item_width: Option<Pixels>,
}

/// What the items were measured with; a change measures them again.
#[derive(Clone, PartialEq)]
struct ItemsMeasureKey {
    width: Pixels,
    size: Size,
    text_style: TextStyle,
    rem_size: Pixels,
    scale_factor: f32,
    sections: Vec<usize>,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self {
            scroll_bounce: None,
            size: Size::default(),
            scrollbar_visible: true,
            max_height: None,
            record_items_height: false,
            hold_items_height: false,
            search_placeholder: None,
            paddings: EdgesRefinement::default(),
            variable_item_width: None,
        }
    }
}

/// The state for List.
///
/// List required all items has the same height, unless
/// [`ListDelegate::variable_item_height`] returns true.
pub struct ListState<D: ListDelegate> {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) query_input: Entity<InputState>,
    options: ListOptions,
    delegate: D,
    last_query: Option<String>,
    /// Whether the highlighted row is the one the running search picked, which
    /// picks again once its rows are there.
    highlighted_by_search: bool,
    scroll_handle: VirtualListScrollHandle,
    rows_cache: RowsCache,
    /// The selected item, or with [`Self::multiple`] the lead item the
    /// keyboard moves from and Enter confirms, selected or not.
    selected_index: Option<IndexPath>,
    /// The selected items; used only with [`Self::multiple`].
    selection: SelectionModel,
    /// The item count `selection` last saw, to tell it when items change.
    selection_rows_count: usize,
    selection_events: Entity<SelectionEvents>,
    item_to_measure_index: IndexPath,
    deferred_scroll_to_index: Option<(IndexPath, ScrollStrategy)>,
    mouse_right_clicked_index: Option<IndexPath>,
    reset_on_cancel: bool,
    /// Items height recorded on the first paint while `hold_items_height` is on.
    held_items_height: Rc<Cell<Option<Pixels>>>,
    /// The items height as last drawn, while it is recorded.
    drawn_items_height: Rc<Cell<Option<Pixels>>>,
    /// The item heights measured at [`Self::variable_item_width`].
    item_heights: Option<(ItemsMeasureKey, ItemHeights)>,
    /// The width of the items and the height of the view as last drawn, with
    /// [`ListDelegate::variable_item_height`].
    drawn_items_size: Option<gpui::Size<Pixels>>,
    /// The first item in view as last drawn, recorded with the size above.
    first_drawn_item: Option<IndexPath>,
    searchable: bool,
    selectable: bool,
    _search_task: Task<()>,
    _load_more_task: Task<()>,
    _query_input_subscription: Subscription,
}

/// The items heights a [`ListState`] records for [`List::hold_items_height`].
#[derive(Clone)]
pub(crate) struct ItemsHeight {
    /// As last drawn.
    pub(crate) drawn: Rc<Cell<Option<Pixels>>>,
    /// As held: a popup above its trigger keeps its items at least this tall.
    pub(crate) held: Rc<Cell<Option<Pixels>>>,
}

impl<D> ListState<D>
where
    D: ListDelegate,
{
    pub fn new(delegate: D, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("List.search_placeholder")));

        let _query_input_subscription =
            cx.subscribe_in(&query_input, window, Self::on_query_input_event);

        Self {
            focus_handle: cx.focus_handle(),
            options: ListOptions::default(),
            delegate,
            rows_cache: RowsCache::default(),
            query_input,
            last_query: None,
            highlighted_by_search: false,
            selected_index: None,
            selection: SelectionModel::new(),
            selection_rows_count: 0,
            selection_events: cx.new(|_| SelectionEvents::new()),
            selectable: true,
            searchable: false,
            item_to_measure_index: IndexPath::default(),
            deferred_scroll_to_index: None,
            mouse_right_clicked_index: None,
            scroll_handle: VirtualListScrollHandle::new(),
            reset_on_cancel: true,
            held_items_height: Rc::default(),
            drawn_items_height: Rc::default(),
            item_heights: None,
            drawn_items_size: None,
            first_drawn_item: None,
            _search_task: Task::ready(()),
            _load_more_task: Task::ready(()),
            _query_input_subscription,
        }
    }

    /// Forget the items height held by [`List::hold_items_height`], so the
    /// next paint records it again. Call it when a popup menu is closed.
    pub(crate) fn reset_held_items_height(&self) {
        self.held_items_height.set(None);
    }

    /// Measure the items again on the next render, for a change to what they
    /// show. Only items sized one by one keep their measured heights.
    pub(crate) fn invalidate_item_heights(&mut self) {
        if let Some((_, heights)) = &mut self.item_heights {
            heights.invalidate();
        }
    }

    /// The width to measure every item at, or `None` to measure one for all of
    /// them. A delegate's items are measured at the window's width until the
    /// list was drawn, as its own is not known before.
    fn variable_item_width(&self, window: &Window, cx: &App) -> Option<Pixels> {
        self.options.variable_item_width.or_else(|| {
            self.delegate.variable_item_height(cx).then(|| {
                self.drawn_items_size
                    .unwrap_or_else(|| window.viewport_size())
                    .width
            })
        })
    }

    /// Record the size the items were just drawn at, and measure them at it on
    /// the next frame when it changed.
    fn set_drawn_items_size(
        &mut self,
        size: gpui::Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if size.width > px(0.) && self.drawn_items_size != Some(size) {
            self.drawn_items_size = Some(size);
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    /// The height reserved for each item, in display order.
    #[cfg(test)]
    pub(crate) fn item_heights_for_test(&self) -> Vec<f32> {
        (0..self.rows_cache.len())
            .filter(|ix| self.rows_cache.get(*ix).is_some_and(|row| row.is_entry()))
            .map(|ix| self.rows_cache.entries_sizes[ix].height.as_f32())
            .collect()
    }

    /// The items heights recorded for [`List::hold_items_height`], shared
    /// with the popup that shows the list.
    pub(crate) fn items_height(&self) -> ItemsHeight {
        ItemsHeight {
            drawn: self.drawn_items_height.clone(),
            held: self.held_items_height.clone(),
        }
    }

    /// Sets whether the list is searchable, default is `false`.
    ///
    /// When `true`, there will be a search input at the top of the list.
    pub fn searchable(mut self, searchable: bool) -> Self {
        self.searchable = searchable;
        self
    }

    pub fn set_searchable(&mut self, searchable: bool, cx: &mut Context<Self>) {
        if self.searchable != searchable {
            self.searchable = searchable;
            cx.notify();
        }
    }

    /// Allows more than one selected item, default is `false`.
    ///
    /// A click then selects an item without confirming it; a double-click or
    /// Enter confirms the lead item. A secondary-click (⌘ on macOS, Ctrl
    /// elsewhere) adds or removes an item, Shift-click and Shift+Up/Down
    /// select a range across sections, ⌘A / Ctrl+A selects every item, and
    /// Escape clears the selection.
    ///
    /// Implement [`ListDelegate::item_key`] to keep the selection on its items
    /// when a search changes the list.
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.selection.set_multiple(multiple);
        self
    }

    pub(crate) fn is_multiple(&self) -> bool {
        self.selection.is_multiple()
    }

    /// The selected items in display order. A
    /// [disabled](ListDelegate::is_item_disabled) item is never selected.
    ///
    /// Scans every item with [`ListDelegate::item_key`] or after selecting
    /// all, so call it when acting on the selection, not while painting.
    pub fn selected_indices(&self, cx: &App) -> Vec<IndexPath> {
        if !self.is_multiple() {
            return self.selected_index.into_iter().collect();
        }
        let rows = ListRows::new(&self.delegate, cx);
        self.selection
            .selected_rows(&rows)
            .into_iter()
            .filter_map(|row| rows.index_path(row))
            .filter(|ix| !self.delegate.is_item_disabled(*ix, cx))
            .collect()
    }

    /// Replaces the selected items; the first becomes the anchor of the next
    /// Shift range and the last the lead. With [`Self::multiple`] disabled
    /// items are skipped; without it only the last item is selected.
    ///
    /// Like [`Self::set_selected_index`], this does not scroll.
    pub fn set_selected_indices(
        &mut self,
        indices: impl IntoIterator<Item = IndexPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_multiple() {
            let ix = indices.into_iter().last();
            self.set_selected_index(ix, window, cx);
            return;
        }
        let changed = self.update_selection(cx, |selection, rows| {
            let indices = indices
                .into_iter()
                .filter_map(|ix| rows.row_of(ix))
                .filter(|row| !rows.is_disabled(*row));
            selection.select_rows(indices, rows)
        });
        self.sync_lead(cx);
        self.delegate
            .set_selected_index(self.selected_index, window, cx);
        self.selection_changed(changed, cx);
    }

    /// Runs `change` on the multiple selection with the current items,
    /// telling the selection first when the items changed. Returns whether
    /// the selection, anchor or lead changed.
    fn update_selection(
        &mut self,
        cx: &App,
        change: impl FnOnce(&mut SelectionModel, &ListRows<'_, D>) -> bool,
    ) -> bool {
        let rows = ListRows::new(&self.delegate, cx);
        let count = rows.count();
        let mut changed = false;
        if count != self.selection_rows_count {
            self.selection_rows_count = count;
            changed |= self.selection.invalidate_rows(count);
        }
        if count > 0 {
            let keyed = rows.row_key(0).is_some();
            if keyed != self.selection.is_keyed() {
                changed |= self.selection.set_keyed(keyed, &rows);
            }
        }
        changed | change(&mut self.selection, &rows)
    }

    /// Takes the lead item from the multiple selection, finding it again by
    /// key after the items changed.
    fn sync_lead(&mut self, cx: &App) {
        let rows = ListRows::new(&self.delegate, cx);
        self.selected_index = self
            .selection
            .lead_row(&rows)
            .and_then(|row| rows.index_path(row));
    }

    fn selection_changed(&mut self, changed: bool, cx: &mut Context<Self>) {
        if changed {
            self.selection_events
                .update(cx, SelectionEvents::emit_change);
            cx.notify();
        }
    }

    /// Changes the multiple selection and moves the lead to `ix`, as a click
    /// or a key does.
    fn change_selection(
        &mut self,
        ix: IndexPath,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut SelectionModel, &ListRows<'_, D>, usize) -> bool,
    ) {
        if !self.selectable || self.delegate.is_item_disabled(ix, cx) {
            return;
        }
        let changed = self.update_selection(cx, |selection, rows| {
            rows.row_of(ix)
                .is_some_and(|row| change(selection, rows, row))
        });
        self.selected_index = Some(ix);
        // A secondary-click may have just deselected the lead.
        self.delegate
            .set_selected_index(self.selected_index(), window, cx);
        cx.emit(ListEvent::Select(ix));
        self.selection_changed(changed, cx);
    }

    /// A click on an item of a multiple selection.
    fn click_item(
        &mut self,
        e: &ClickEvent,
        ix: IndexPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = e.modifiers();
        let secondary = modifiers.secondary(cx);
        // A double-click selects only that item and confirms it, whatever
        // the modifiers, rather than toggling it back out.
        let double_click = e.click_count() >= 2;
        self.change_selection(ix, window, cx, |selection, rows, row| {
            if double_click {
                selection.select_only(row, rows)
            } else if modifiers.shift {
                selection.extend_to(row, secondary, rows)
            } else if secondary {
                selection.toggle(row, rows)
            } else {
                selection.select_only(row, rows)
            }
        });
        if double_click {
            self.on_action_confirm(&Confirm { secondary: false }, window, cx);
        }
    }

    /// Moves the lead to the next enabled item up or down, without wrapping,
    /// and selects the range from the anchor to it.
    fn extend_selection(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_lead(cx);
        let rows = ListRows::new(&self.delegate, cx);
        let lead = self.selected_index.and_then(|ix| rows.row_of(ix));
        let Some(ix) = rows
            .next_enabled(lead, forward)
            .and_then(|row| rows.index_path(row))
        else {
            return;
        };
        self.change_selection(ix, window, cx, |selection, rows, row| {
            selection.extend_to(row, false, rows)
        });
        // As in `select_item`: show the scrollbar if the key scrolls.
        gpui_base::reveal_scrollbar(&self.scroll_handle, window, cx);
        self.scroll_to_selected_item(window, cx);
    }

    fn on_action_extend_up(
        &mut self,
        _: &ExtendSelectionUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(false, window, cx);
    }

    fn on_action_extend_down(
        &mut self,
        _: &ExtendSelectionDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(true, window, cx);
    }

    fn on_action_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selectable {
            cx.propagate();
            return;
        }
        let changed = self.update_selection(cx, |selection, rows| {
            // The model counts disabled items, which are never selected, so
            // ask whether an enabled one was not.
            let adds_item = (0..rows.count()).any(|row| {
                !rows.is_disabled(row) && !selection.is_row_selected(row, || rows.row_key(row))
            });
            selection.select_all(rows) && adds_item
        });
        self.selection_changed(changed, cx);
    }

    /// Selects only `ix` in a multiple selection, or clears it with `None`.
    /// A disabled `ix` changes nothing.
    fn select_only(&mut self, ix: Option<IndexPath>, window: &mut Window, cx: &mut Context<Self>) {
        if ix.is_some_and(|ix| self.delegate.is_item_disabled(ix, cx)) {
            return;
        }
        let changed = match ix {
            Some(ix) => self.update_selection(cx, |selection, rows| {
                rows.row_of(ix)
                    .is_some_and(|row| selection.select_only(row, rows))
            }),
            None => self.selection.clear(&ListRows::new(&self.delegate, cx)),
        };
        self.selected_index = ix;
        self.delegate.set_selected_index(ix, window, cx);
        self.selection_changed(changed, cx);
    }

    /// Sets whether the list is selectable, default is true.
    pub fn selectable(mut self, selectable: bool) -> Self {
        self.selectable = selectable;
        self
    }

    /// Sets whether the list is selectable, default is true.
    pub fn set_selectable(&mut self, selectable: bool, cx: &mut Context<Self>) {
        self.selectable = selectable;
        cx.notify();
    }

    pub fn delegate(&self) -> &D {
        &self.delegate
    }

    /// Returns the entity that emits [`SelectionChange`] when the multiple
    /// selection changes; read it with [`Self::selected_indices`].
    ///
    /// [`SelectionChange`]: gpui_base::SelectionChange
    pub fn selection_events(&self) -> &Entity<SelectionEvents> {
        &self.selection_events
    }

    pub fn delegate_mut(&mut self) -> &mut D {
        &mut self.delegate
    }

    /// Focus the list, if the list is searchable, focus the search input.
    pub fn focus(&mut self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    /// Return true if either the list or the search input is focused.
    pub(crate) fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.is_focused(window) || self.query_input.focus_handle(cx).is_focused(window)
    }

    /// Set the selected index of the list,
    /// this will also scroll to the selected item.
    pub(crate) fn _set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selectable {
            return;
        }

        self.highlighted_by_search = false;
        if self.is_multiple() {
            self.select_only(ix, window, cx);
        } else {
            self.selected_index = ix;
            self.delegate.set_selected_index(ix, window, cx);
        }
        self.scroll_to_selected_item(window, cx);
    }

    /// Set the selected index of the list,
    /// this method will not scroll to the selected item.
    ///
    /// With [`Self::multiple`], selects only that item, unless it is
    /// [disabled](ListDelegate::is_item_disabled).
    pub fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.highlighted_by_search = false;
        if self.is_multiple() {
            self.select_only(ix, window, cx);
            return;
        }
        self.selected_index = ix;
        self.delegate.set_selected_index(ix, window, cx);
    }

    /// The selected item. With [`Self::multiple`], the lead item while it is
    /// selected; see [`Self::selected_indices`] for every selected item.
    pub fn selected_index(&self) -> Option<IndexPath> {
        self.selected_index.filter(|_| {
            !self.is_multiple()
                || self
                    .selection
                    .lead()
                    .is_some_and(|lead| self.selection.contains(lead))
        })
    }

    /// Set the index of the item that has been right clicked.
    pub fn set_right_clicked_index(
        &mut self,
        ix: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mouse_right_clicked_index = ix;
        self.delegate.set_right_clicked_index(ix, window, cx);
    }

    /// Returns the index of the item that has been right clicked.
    pub fn right_clicked_index(&self) -> Option<IndexPath> {
        self.mouse_right_clicked_index
    }

    /// Set the query text of the search input, this will trigger a search.
    pub fn set_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let query = query.to_string();
        self.query_input.update(cx, |input, cx| {
            input.set_value(query.clone(), window, cx);
        });

        // `set_value` does not emit `InputEvent::Change`, so start the search here.
        self.start_search(query.trim().to_string(), window, cx);
    }

    /// Set a specific list item for measurement.
    ///
    /// If the item is absent, measure the first item in the first non-empty section.
    pub fn set_item_to_measure_index(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.item_to_measure_index = ix;
        cx.notify();
    }

    /// Scroll to the item at the given index.
    pub fn scroll_to_item(
        &mut self,
        ix: IndexPath,
        strategy: ScrollStrategy,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix.section == 0 && ix.row == 0 {
            // If the item is the first item, scroll to the top.
            //
            // The top is applied to the offset right away, so an earlier
            // deferred target must be dropped: the next frame would resolve it
            // and scroll away from the top again.
            self.deferred_scroll_to_index = None;
            let mut offset = self.scroll_handle.base_handle().offset();
            offset.y = px(0.);
            self.scroll_handle.base_handle().set_offset(offset);
            cx.notify();
            return;
        }
        self.deferred_scroll_to_index = Some((ix, strategy));
        cx.notify();
    }

    /// Get scroll handle
    pub fn scroll_handle(&self) -> &VirtualListScrollHandle {
        &self.scroll_handle
    }

    pub fn scroll_to_selected_item(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.selected_index {
            self.deferred_scroll_to_index = Some((ix, ScrollStrategy::Top));
            cx.notify();
        }
    }

    fn on_query_input_event(
        &mut self,
        state: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let text = state.read(cx).value();
                let text = text.trim().to_string();
                if Some(&text) == self.last_query.as_ref() {
                    return;
                }

                self.start_search(text, window, cx);
            }
            _ => {}
        }
    }

    /// Search for an input showing this list under its field. The rows only
    /// help type the text, so unlike a search box, nothing gets highlighted.
    pub(crate) fn search_from_input(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search(query, false, window, cx);
    }

    /// Drop the search in flight, with whatever its delegate task still had to do.
    pub(crate) fn cancel_search(&mut self) {
        self._search_task = Task::ready(());
    }

    pub(crate) fn has_items(&self, cx: &App) -> bool {
        (0..self.delegate.sections_count(cx).max(1))
            .any(|section| self.delegate.items_count(section, cx) > 0)
    }

    /// Whether the selection still points at a row: results that arrive after
    /// it was made may have fewer.
    pub(crate) fn selected_item_exists(&self, cx: &App) -> bool {
        self.selected_index
            .is_some_and(|ix| ix.row < self.delegate.items_count(ix.section, cx))
    }

    /// Select the first row, even before the rows have been laid out.
    pub(crate) fn select_first_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let section = (0..self.delegate.sections_count(cx).max(1))
            .find(|section| self.delegate.items_count(*section, cx) > 0);
        if let Some(section) = section {
            self.select_item(IndexPath::default().section(section), window, cx);
        }
    }

    /// Like `on_action_select_prev`, but above the first row is nothing
    /// instead of the last row.
    pub(crate) fn select_prev_or_none(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected_index else {
            return;
        };
        let prev = self.rows_cache.prev(Some(selected));
        let wrapped = self.rows_cache.position_of(&prev) >= self.rows_cache.position_of(&selected);
        if wrapped {
            self._set_selected_index(None, window, cx);
            cx.notify();
        } else {
            self.select_item(prev, window, cx);
        }
    }

    fn start_search(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.search(query, true, window, cx);
    }

    /// Search with `query`, highlighting the first row when `highlight_first`
    /// and there are rows, and nothing otherwise.
    fn search(
        &mut self,
        query: String,
        highlight_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_searching(true, window, cx);
        // From here on, not when the rows arrive: going back to the query
        // before this one has to search again, or this one's rows would land
        // under a text they do not match.
        self.last_query = Some(query.clone());
        let search = self.delegate.perform_search(&query, window, cx);
        self.invalidate_item_heights();

        if self.is_multiple() {
            // Keyed items keep their selection through the new results;
            // positions would point at other items, so the selection, anchor
            // and lead start over.
            let changed = if self.selection.is_keyed() {
                self.selection.invalidate_rows(self.selection_rows_count)
            } else {
                self.selection.reset(&ListRows::new(&self.delegate, cx))
            };
            self.selected_index = None;
            self.selection_changed(changed, cx);
        } else if highlight_first {
            self.highlight_first_match(window, cx);
        } else {
            self._set_selected_index(None, window, cx);
        }

        self._search_task = cx.spawn_in(window, async move |this, window| {
            search.await;

            _ = this.update_in(window, |this, window, cx| {
                // The rows of a search that took a while are only here now. One
                // that the user chose meanwhile stays, if it is still there.
                let rows = ListRows::new(&this.delegate, cx);
                let is_gone = |ix| rows.row_of(ix).is_none();
                let chosen = this.selected_index.filter(|_| !this.is_multiple());
                if this.highlighted_by_search || chosen.is_some_and(is_gone) {
                    this.highlight_first_match(window, cx);
                }
                // Heights of the previous results would misplace the first
                // rows the list returns to.
                this.item_heights = None;
                this.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
            });

            // Always wait 100ms to avoid flicker
            window
                .background_executor()
                .timer(Duration::from_millis(100))
                .await;
            _ = this.update_in(window, |this, window, cx| {
                this.set_searching(false, window, cx);
            });
        });
    }

    /// Highlights the first row that is not disabled, as the arrow keys would.
    fn highlight_first_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The row cache is a frame behind the delegate: a search may have
        // emptied or refilled the list since the last render. Ask the
        // delegate which row exists now, rather than the cache, so that
        // Enter confirms the first match instead of a row that is gone.
        let rows = ListRows::new(&self.delegate, cx);
        let first = rows
            .next_enabled(None, true)
            .and_then(|row| rows.index_path(row));
        self._set_selected_index(first, window, cx);
        self.highlighted_by_search = true;
    }

    fn set_searching(&mut self, searching: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.query_input
            .update(cx, |input, cx| input.set_loading(searching, window, cx));
    }

    /// Dispatch delegate's `load_more` method when the
    /// visible range is near the end.
    fn load_more_if_need(
        &mut self,
        entities_count: usize,
        visible_end: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // FIXME: Here need void sections items count.

        let threshold = self.delegate.load_more_threshold();
        // Securely handle subtract logic to prevent attempt
        // to subtract with overflow
        if visible_end >= entities_count.saturating_sub(threshold) {
            if !self.delegate.has_more(cx) {
                return;
            }

            self._load_more_task = cx.spawn_in(window, async move |view, cx| {
                _ = view.update_in(cx, |view, window, cx| {
                    view.delegate.load_more(window, cx);
                });
            });
        }
    }

    pub(crate) fn reset_on_cancel(mut self, reset: bool) -> Self {
        self.reset_on_cancel = reset;
        self
    }

    pub(crate) fn on_action_cancel(
        &mut self,
        _: &Cancel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.propagate();
        if self.reset_on_cancel {
            self._set_selected_index(None, window, cx);
        }

        self.delegate.cancel(window, cx);
        cx.emit(ListEvent::Cancel);
        cx.notify();
    }

    pub(crate) fn on_action_confirm(
        &mut self,
        confirm: &Confirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rows_cache.len() == 0 {
            return;
        }

        // In a multiple list, the lead only while it is selected.
        let Some(ix) = self.selected_index() else {
            return;
        };

        self.delegate.set_selected_index(Some(ix), window, cx);
        self.delegate.confirm(confirm.secondary, window, cx);
        cx.emit(ListEvent::Confirm(ix));
        cx.notify();
    }

    fn select_item(&mut self, ix: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selectable {
            return;
        }
        // The keys move the selection, so show the scrollbar if it scrolls.
        gpui_base::reveal_scrollbar(&self.scroll_handle, window, cx);

        if self.is_multiple() {
            self.change_selection(ix, window, cx, |selection, rows, row| {
                selection.select_only(row, rows)
            });
            self.scroll_to_selected_item(window, cx);
            return;
        }

        self.highlighted_by_search = false;
        self.selected_index = Some(ix);
        self.delegate.set_selected_index(Some(ix), window, cx);
        self.scroll_to_selected_item(window, cx);
        cx.emit(ListEvent::Select(ix));
        cx.notify();
    }

    pub(crate) fn on_action_select_prev(
        &mut self,
        _: &SelectUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rows_cache.len() == 0 {
            return;
        }

        if let Some(ix) = self.adjacent_enabled_item(false, cx) {
            self.select_item(ix, window, cx);
        }
    }

    pub(crate) fn on_action_select_next(
        &mut self,
        _: &SelectDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rows_cache.len() == 0 {
            return;
        }

        if let Some(ix) = self.adjacent_enabled_item(true, cx) {
            self.select_item(ix, window, cx);
        }
    }

    pub(crate) fn on_action_select_first(
        &mut self,
        _: &SelectFirst,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.end_enabled_item(false, cx) {
            self.select_item(ix, window, cx);
        }
    }

    pub(crate) fn on_action_select_last(
        &mut self,
        _: &SelectLast,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.end_enabled_item(true, cx) {
            self.select_item(ix, window, cx);
        }
    }

    pub(crate) fn on_action_select_page_up(
        &mut self,
        _: &SelectPageUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.page_enabled_item(false, window, cx) {
            self.select_item(ix, window, cx);
        }
    }

    pub(crate) fn on_action_select_page_down(
        &mut self,
        _: &SelectPageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.page_enabled_item(true, window, cx) {
            self.select_item(ix, window, cx);
        }
    }

    fn page_enabled_item(&self, forward: bool, window: &Window, cx: &App) -> Option<IndexPath> {
        let Some(selected) = self
            .selected_index
            .and_then(|ix| self.rows_cache.position_of(&ix))
        else {
            return self.end_enabled_item(false, cx);
        };

        let view_height = self.scroll_handle.base_handle().bounds().size.height;
        let padding = |edge: Option<DefiniteLength>| {
            edge.map_or(px(0.), |edge| {
                edge.to_pixels(view_height.into(), window.rem_size())
            })
        };
        let paddings = &self.options.paddings;
        let page_height = view_height - padding(paddings.top) - padding(paddings.bottom);

        let rows_count = match forward {
            true => self.rows_cache.len() - selected - 1,
            false => selected,
        };
        let mut height = px(0.);
        let mut item = None;
        for distance in 1..=rows_count {
            let row = match forward {
                true => selected + distance,
                false => selected - distance,
            };
            height += self.rows_cache.entries_sizes[row].height;
            if height > page_height && item.is_some() {
                break;
            }
            if let Some(RowEntry::Entry(ix)) = self.rows_cache.get(row)
                && !self.delegate.is_item_disabled(ix, cx)
            {
                item = Some(ix);
            }
        }
        item
    }

    /// The first item that is not disabled, or the last one when `last`, or
    /// `None` when every item is disabled.
    fn end_enabled_item(&self, last: bool, cx: &App) -> Option<IndexPath> {
        let mut ix = None;
        for _ in 0..self.rows_cache.items_count() {
            let next = if last {
                self.rows_cache.prev(ix)
            } else {
                self.rows_cache.next(ix)
            };
            if !self.delegate.is_item_disabled(next, cx) {
                return Some(next);
            }
            ix = Some(next);
        }
        None
    }

    /// The next item that is not disabled, wrapping at the ends, or `None`
    /// when every item is disabled.
    fn adjacent_enabled_item(&self, forward: bool, cx: &App) -> Option<IndexPath> {
        let mut ix = self.selected_index;
        for _ in 0..self.rows_cache.items_count() {
            let next = if forward {
                self.rows_cache.next(ix)
            } else {
                self.rows_cache.prev(ix)
            };
            if !self.delegate.is_item_disabled(next, cx) {
                return Some(next);
            }
            ix = Some(next);
        }
        None
    }

    fn prepare_items_if_needed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sections_count = self.delegate.sections_count(cx).max(1);
        let mut measured_size = MeasuredEntrySize::default();

        // Measure the item_height and section header/footer height.
        let available_space = size(AvailableSpace::MinContent, AvailableSpace::MinContent);
        // Use the fallback for this measurement without overwriting the caller's configured index.
        let requested = self.item_to_measure_index;
        let item_to_measure = if requested.section < sections_count
            && requested.row < self.delegate.items_count(requested.section, cx)
        {
            Some(requested)
        } else {
            (0..sections_count)
                .find(|section| self.delegate.items_count(*section, cx) > 0)
                .map(|section| IndexPath::default().section(section))
        };
        // Empty sections are skipped, so section 0 may render no header or
        // footer. Measure the section the sample row comes from instead.
        let section_to_measure = item_to_measure.map(|ix| ix.section).unwrap_or(0);
        let variable = self.variable_item_width(window, cx).is_some();
        if let Some(index) = item_to_measure.filter(|_| !variable) {
            measured_size.item_size = self
                .render_list_item(index, window, cx)
                .into_any_element()
                .layout_as_root(available_space, window, cx);
        }

        if let Some(mut el) = self
            .delegate
            .render_section_header(section_to_measure, window, cx)
            .map(|r| r.into_any_element())
        {
            measured_size.section_header_size = el.layout_as_root(available_space, window, cx);
        }
        if let Some(mut el) = self
            .delegate
            .render_section_footer(section_to_measure, window, cx)
            .map(|r| r.into_any_element())
        {
            measured_size.section_footer_size = el.layout_as_root(available_space, window, cx);
        }

        let item_heights = self.measure_item_heights(sections_count, &measured_size, window, cx);
        self.rows_cache.prepare_if_needed(
            sections_count,
            measured_size,
            item_heights,
            cx,
            |section_ix, cx| self.delegate.items_count(section_ix, cx),
        );

        let items_count = self.rows_cache.items_count();
        if self.is_multiple() && items_count != self.selection_rows_count {
            self.selection_rows_count = items_count;
            if self.selection.invalidate_rows(items_count) {
                self.selection_events
                    .update(cx, SelectionEvents::emit_change);
            }
        }
    }

    /// The height of every item when they are sized one by one, measured only
    /// when something they depend on changed: the items near the view now, and
    /// the rest over the next frames.
    fn measure_item_heights(
        &mut self,
        sections_count: usize,
        measured_size: &MeasuredEntrySize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Rc<Vec<Pixels>>> {
        /// What a frame may spend on items that are not needed to draw it.
        const ITEMS_PER_FRAME: usize = 24;

        let Some(width) = self.variable_item_width(window, cx) else {
            self.item_heights = None;
            return None;
        };
        // Nothing tells the list when a delegate's items show something else,
        // so those in view are measured each time.
        let view_height = self.options.variable_item_width.is_none().then(|| {
            self.drawn_items_size
                .unwrap_or_else(|| window.viewport_size())
                .height
        });
        let key = ItemsMeasureKey {
            width,
            size: self.options.size,
            text_style: window.text_style(),
            rem_size: window.rem_size(),
            scale_factor: window.scale_factor(),
            sections: (0..sections_count)
                .map(|section| self.delegate.items_count(section, cx))
                .collect(),
        };
        let items_count = key.sections.iter().sum();

        // The heights so far stay as estimates, so the view keeps its place
        // while the items are measured again.
        let mut fresh = false;
        let mut heights = match self.item_heights.take() {
            Some((measured, heights)) if measured == key => heights,
            Some((_, mut heights)) if heights.len() > 0 => {
                heights.resize(items_count);
                heights.invalidate();
                heights
            }
            _ => {
                fresh = true;
                ItemHeights::new(items_count, px(0.))
            }
        };
        if heights.is_complete() && (view_height.is_none() || items_count == 0) {
            let result = heights.heights();
            self.item_heights = Some((key, heights));
            return Some(result);
        }

        let header = measured_size.section_header_size.height;
        let footer = measured_size.section_footer_size.height;
        let row_of = |ix: IndexPath| {
            let count = *key.sections.get(ix.section)?;
            (ix.row < count).then(|| key.sections[..ix.section].iter().sum::<usize>() + ix.row)
        };
        // The first item in view, from `first` on, and where it starts.
        let top_item = |heights: &[Pixels], offset: Pixels, first: usize| {
            let (mut row, mut top) = (0, px(0.));
            for count in key.sections.iter().filter(|count| **count > 0) {
                top += header;
                for _ in 0..*count {
                    if (row >= first && top + heights[row] > offset) || row + 1 == heights.len() {
                        return (row, top);
                    }
                    top += heights[row];
                    row += 1;
                }
                top += footer;
            }
            (row, top)
        };

        let extent = match self.options.max_height {
            Some(Length::Definite(DefiniteLength::Absolute(height))) => {
                height.to_pixels(window.rem_size())
            }
            _ => window.viewport_size().height,
        };
        let target = self.deferred_scroll_to_index.and_then(|(ix, _)| row_of(ix));
        let mut offset = self.scroll_handle.base_handle().offset();
        // At its top, a list stays there.
        let first_drawn = self
            .first_drawn_item
            .filter(|_| offset.y < px(0.))
            .and_then(row_of)
            .unwrap_or(0);
        // Items scroll under the padding, still in view.
        let padding_top = self.options.paddings.top.map_or(px(0.), |top| {
            top.to_pixels(view_height.unwrap_or_default().into(), window.rem_size())
        });

        let available_space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        let sections = key.sections.clone();
        let mut measure = |row: usize| {
            let (mut section, mut row) = (0, row);
            while row >= sections[section] {
                row -= sections[section];
                section += 1;
            }
            self.render_list_item(IndexPath::new(row).section(section), window, cx)
                .into_any_element()
                .layout_as_root(available_space, window, cx)
                .height
        };

        if fresh {
            heights = ItemHeights::new(items_count, measure(target.unwrap_or(0)));
        }
        let before = heights.heights();
        // The item that keeps its place while others change height: the first
        // in view, or the one that was before the list scrolled up, as those
        // that scroll in above it may have changed since they were measured.
        let (mut anchor, mut anchor_top) = top_item(&before, -offset.y, first_drawn);
        if view_height.is_some_and(|height| anchor_top + offset.y >= height) {
            // That one scrolled out of view.
            (anchor, anchor_top) = top_item(&before, -offset.y, 0);
        }
        // The view may start far inside a tall item.
        let hidden = (-offset.y - anchor_top).clamp(px(0.), before[anchor]);
        // A list that scrolls to an item shows it at an edge of the view or
        // within it, so the items around it are the ones to be drawn.
        let mut count = match (view_height, target) {
            (Some(height), Some(target)) => heights.remeasure(target, height, height, &mut measure),
            (Some(height), None) => {
                let top = anchor_top + offset.y;
                heights.remeasure(anchor, top + padding_top, height - top, &mut measure)
            }
            (None, _) => 0,
        };
        count += match target {
            Some(target) => heights.measure_around(target, extent, &mut measure),
            None => heights.measure_around(anchor, extent + hidden, &mut measure),
        };
        if fresh {
            // A search returns to the top.
            count += heights.measure_around(0, extent, &mut measure);
        }
        heights.measure_next(ITEMS_PER_FRAME.saturating_sub(count), &mut measure);

        let result = heights.heights();
        if !fresh {
            let moved = (0..anchor).fold(px(0.), |moved, row| moved + result[row] - before[row]);
            if moved != px(0.) && offset.y < px(0.) && anchor_top > px(0.) {
                offset.y -= moved;
                self.scroll_handle.base_handle().set_offset(offset);
            }
        }
        if !heights.is_complete() {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        self.item_heights = Some((key, heights));
        Some(result)
    }

    fn render_list_item(
        &mut self,
        ix: IndexPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let disabled = self.delegate.is_item_disabled(ix, cx);
        let selectable = self.selectable && !disabled;
        let multiple = self.is_multiple();
        let position = self.rows_cache.item_position_of(&ix);
        // A Select All or Shift range spans disabled items, but they are
        // never selected.
        let selected = if multiple {
            !disabled
                && position.is_some_and(|position| {
                    self.selection
                        .is_row_selected(position - 1, || self.delegate.item_key(ix, cx))
                })
        } else {
            self.selected_index.map(|s| s.eq_row(ix)).unwrap_or(false)
        };
        // Neighbors in the same section only: a header or footer separates
        // the items of different sections.
        let (previous_selected, next_selected) = match position {
            Some(position) if selected && multiple => {
                let row_selected = |row: usize, ix: IndexPath| {
                    !self.delegate.is_item_disabled(ix, cx)
                        && self
                            .selection
                            .is_row_selected(row, || self.delegate.item_key(ix, cx))
                };
                (
                    ix.row > 0 && row_selected(position - 2, ix.row(ix.row - 1)),
                    ix.row + 1 < self.delegate.items_count(ix.section, cx)
                        && row_selected(position, ix.row(ix.row + 1)),
                )
            }
            _ => (false, false),
        };
        let mouse_right_clicked = self
            .mouse_right_clicked_index
            .map(|s| s.eq_row(ix))
            .unwrap_or(false);
        let id = SharedString::from(format!("list-item-{}", ix));

        let total_items = self.rows_cache.items_count();
        let position_in_set = position.map_or(ix.row, |position| position - 1);
        let accessibility_label = self.delegate.item_accessibility_label(ix, cx);

        div()
            .id(id)
            .test_support()
            .role(Role::ListItem)
            .when_some(accessibility_label, |this, label| this.aria_label(label))
            .aria_position_in_set(position_in_set)
            .aria_size_of_set(total_items)
            .aria_selected(selected)
            .w_full()
            .relative()
            .overflow_hidden()
            .children(self.delegate.render_item(ix, window, cx).map(|item| {
                item.selected(selected)
                    .selected_neighbors(previous_selected, next_selected)
                    .secondary_selected(mouse_right_clicked)
            }))
            .when(selectable, |this| {
                this.on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    this.set_right_clicked_index(None, window, cx);
                    if multiple {
                        this.click_item(e, ix, window, cx);
                        return;
                    }
                    this.highlighted_by_search = false;
                    this.selected_index = Some(ix);
                    this.on_action_confirm(
                        &Confirm {
                            secondary: e.modifiers().secondary(cx),
                        },
                        window,
                        cx,
                    );
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, window, cx| {
                        this.set_right_clicked_index(Some(ix), window, cx);
                        cx.notify();
                    }),
                )
            })
    }

    fn render_items(
        &mut self,
        items_count: usize,
        entities_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let rows_cache = self.rows_cache.clone();
        let scrollbar_visible = self.options.scrollbar_visible;
        let scroll_handle = self.scroll_handle.clone();
        let record_items_height = self.options.record_items_height;
        let held_items_height = self.held_items_height.clone();
        let drawn_items_height = self.drawn_items_height.clone();
        let items_min_height = self
            .options
            .hold_items_height
            .then(|| held_items_height.get())
            .flatten();
        let record_items_size =
            self.options.variable_item_width.is_none() && self.delegate.variable_item_height(cx);
        let paddings = self.options.paddings.clone();
        let state = cx.entity();
        let item_to_measure_index = rows_cache
            .position_of(&self.item_to_measure_index)
            .or_else(|| rows_cache.first_entry_position())
            .unwrap_or(0);

        v_flex()
            .flex_grow_1()
            .relative()
            .size_full()
            .when_some(self.options.max_height, |this, h| this.max_h(h))
            .when_some(items_min_height, |this, h| this.min_h(h))
            .when(record_items_height, |this| {
                this.on_prepaint(move |bounds, _, _| {
                    drawn_items_height.set(Some(bounds.size.height));
                    if held_items_height.get().is_none() && bounds.size.height > px(0.) {
                        held_items_height.set(Some(bounds.size.height));
                    }
                })
            })
            .when(record_items_size, |this| {
                this.on_prepaint(move |bounds, window, cx| {
                    let rem_size = window.rem_size();
                    let padding = |edge: Option<DefiniteLength>| {
                        edge.map_or(px(0.), |edge| {
                            edge.to_pixels(bounds.size.width.into(), rem_size)
                        })
                    };
                    let width =
                        bounds.size.width - padding(paddings.left) - padding(paddings.right);
                    state.update(cx, |state, cx| {
                        state.set_drawn_items_size(size(width, bounds.size.height), window, cx)
                    });
                })
            })
            .overflow_hidden()
            .when(items_count == 0, |this| {
                this.child(self.delegate.render_empty(window, cx))
            })
            .when(items_count > 0, {
                |this| {
                    this.child(
                        v_virtual_list(
                            cx.entity(),
                            "virtual-list",
                            rows_cache.entries_sizes.clone(),
                            move |list, visible_range: Range<usize>, window, cx| {
                                if record_items_size {
                                    list.first_drawn_item = visible_range
                                        .clone()
                                        .filter_map(|ix| rows_cache.get(ix))
                                        .find(RowEntry::is_entry)
                                        .map(|entry| entry.index());
                                }

                                list.load_more_if_need(
                                    entities_count,
                                    visible_range.end,
                                    window,
                                    cx,
                                );

                                // NOTE: Here the v_virtual_list would not able to have gap_y,
                                // because the section header, footer is always have rendered as a empty child item,
                                // even the delegate give a None result.

                                visible_range
                                    .map(|ix| {
                                        let Some(entry) = rows_cache.get(ix) else {
                                            return div();
                                        };

                                        div().children(match entry {
                                            RowEntry::Entry(index) => Some(
                                                list.render_list_item(index, window, cx)
                                                    .into_any_element(),
                                            ),
                                            RowEntry::SectionHeader(section_ix) => list
                                                .delegate_mut()
                                                .render_section_header(section_ix, window, cx)
                                                .map(|r| r.into_any_element()),
                                            RowEntry::SectionFooter(section_ix) => list
                                                .delegate_mut()
                                                .render_section_footer(section_ix, window, cx)
                                                .map(|r| r.into_any_element()),
                                        })
                                    })
                                    .collect::<Vec<_>>()
                            },
                        )
                        .with_item_to_measure_index(item_to_measure_index)
                        .paddings(self.options.paddings.clone())
                        .when(self.options.max_height.is_some(), |this| {
                            this.with_sizing_behavior(ListSizingBehavior::Infer)
                        })
                        .track_scroll(&scroll_handle)
                        .map(|list| {
                            gpui_base::ScrollBounce::new("list-scroll-bounce", &scroll_handle, list)
                                .when_some(self.options.scroll_bounce, |bounce, on| {
                                    bounce.enabled(on)
                                })
                        })
                        .into_any_element(),
                    )
                }
            })
            .when(scrollbar_visible, |this| {
                this.child(Scrollbar::vertical(&scroll_handle).viewport_from_layout())
            })
    }
}

impl<D> Focusable for ListState<D>
where
    D: ListDelegate,
{
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.searchable {
            self.query_input.focus_handle(cx)
        } else {
            self.focus_handle.clone()
        }
    }
}
impl<D> EventEmitter<ListEvent> for ListState<D> where D: ListDelegate {}
impl<D> Render for ListState<D>
where
    D: ListDelegate,
{
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_items_if_needed(window, cx);

        // Scroll to the selected item if it is set, and again once the list was
        // drawn when the items were not measured at its width yet.
        let scroll_to_index = self.deferred_scroll_to_index;
        if self.drawn_items_size.is_some() || !self.delegate.variable_item_height(cx) {
            self.deferred_scroll_to_index = None;
        }
        if let Some((ix, strategy)) = scroll_to_index {
            if let Some(item_ix) = self.rows_cache.position_of(&ix) {
                self.scroll_handle.scroll_to_item(item_ix, strategy);
            }
        }

        let loading = self.delegate().loading(cx);
        let query_input = if self.searchable {
            // sync placeholder
            if let Some(placeholder) = &self.options.search_placeholder {
                self.query_input.update(cx, |input, cx| {
                    input.set_placeholder(placeholder.clone(), window, cx);
                });
            }
            Some(self.query_input.clone())
        } else {
            None
        };

        let loading_view = if loading {
            Some(self.delegate.render_loading(window, cx).into_any_element())
        } else {
            None
        };
        let initial_view = if let Some(input) = &query_input {
            if input.read(cx).value().is_empty() {
                self.delegate.render_initial(window, cx)
            } else {
                None
            }
        } else {
            None
        };
        let items_count = self.rows_cache.items_count();
        let entities_count = self.rows_cache.len();
        let mouse_right_clicked_index = self.mouse_right_clicked_index;
        let multiple = self.is_multiple() && self.selectable;

        v_flex()
            .key_context("List")
            .id("list-state")
            .track_focus(&self.focus_handle)
            .role(Role::List)
            .size_full()
            .relative()
            .overflow_hidden()
            .when_some(query_input, |this, input| {
                this.child(
                    div()
                        .map(|this| match self.options.size {
                            Size::Small => this.px_1p5(),
                            _ => this.px_2(),
                        })
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(
                            Input::new(&input)
                                .with_size(self.options.size)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .cleanable(true)
                                .p_0()
                                .appearance(false),
                        ),
                )
            })
            .when(!loading, |this| {
                this.on_action(cx.listener(Self::on_action_cancel))
                    .on_action(cx.listener(Self::on_action_confirm))
                    .on_action(cx.listener(Self::on_action_select_next))
                    .on_action(cx.listener(Self::on_action_select_prev))
                    .on_action(cx.listener(Self::on_action_select_first))
                    .on_action(cx.listener(Self::on_action_select_last))
                    .on_action(cx.listener(Self::on_action_select_page_up))
                    .on_action(cx.listener(Self::on_action_select_page_down))
                    // Registered only for a multiple selection, so these keys
                    // keep propagating from a single-selection list.
                    .when(multiple, |this| {
                        this.on_action(cx.listener(Self::on_action_extend_up))
                            .on_action(cx.listener(Self::on_action_extend_down))
                            .on_action(cx.listener(Self::on_action_select_all))
                    })
                    .map(|this| {
                        if let Some(view) = initial_view {
                            this.child(view)
                        } else {
                            this.child(self.render_items(items_count, entities_count, window, cx))
                        }
                    })
                    // Click out to cancel right clicked row
                    .when(mouse_right_clicked_index.is_some(), |this| {
                        this.on_mouse_down_out(cx.listener(|this, _, window, cx| {
                            this.set_right_clicked_index(None, window, cx);
                            cx.notify();
                        }))
                    })
            })
            .children(loading_view)
    }
}

/// The List element.
#[derive(IntoElement)]
pub struct List<D: ListDelegate + 'static> {
    state: Entity<ListState<D>>,
    style: StyleRefinement,
    options: ListOptions,
}

impl<D> List<D>
where
    D: ListDelegate + 'static,
{
    /// Create a new List element with the given ListState entity.
    pub fn new(state: &Entity<ListState<D>>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            options: ListOptions::default(),
        }
    }

    /// Set whether the scrollbar is visible, default is `true`.
    pub fn scrollbar_visible(mut self, visible: bool) -> Self {
        self.options.scrollbar_visible = visible;
        self
    }

    /// Bounce at the vertical boundaries. On by default on iOS, Android and
    /// macOS, off elsewhere; reduced motion disables displacement.
    pub fn scroll_bounce(mut self, enabled: bool) -> Self {
        self.options.scroll_bounce = Some(enabled);
        self
    }

    /// Sets the placeholder text for the search input.
    pub fn search_placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.options.search_placeholder = Some(placeholder.into());
        self
    }

    /// Record the items area height on its first paint and, while `hold` is
    /// true, keep the area at least that tall, so a search that filters items
    /// does not shrink (and move) a popup menu opened above its trigger.
    ///
    /// Reset with [`ListState::reset_held_items_height`].
    pub(crate) fn hold_items_height(mut self, hold: bool) -> Self {
        self.options.record_items_height = true;
        self.options.hold_items_height = hold;
        self
    }

    /// With a width, size each item to its own content at that width instead
    /// of the first item's height.
    ///
    /// Items near the view are measured first and the rest over the next
    /// frames. Heights are kept until the number of items, their width or their
    /// text style changes; report other changes to what the items show with
    /// [`ListState::invalidate_item_heights`].
    pub(crate) fn variable_item_width(mut self, width: Option<Pixels>) -> Self {
        self.options.variable_item_width = width;
        self
    }
}

impl<D> Styled for List<D>
where
    D: ListDelegate + 'static,
{
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<D> Sizable for List<D>
where
    D: ListDelegate + 'static,
{
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.options.size = size.into();
        self
    }
}

impl<D> RenderOnce for List<D>
where
    D: ListDelegate + 'static,
{
    fn render(mut self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        // Take paddings, max_height to options, and clear them from style,
        // because they would be applied to the inner virtual list.
        self.options.paddings = self.style.padding.clone();
        self.options.max_height = self.style.max_size.height;
        self.style.padding = EdgesRefinement::default();
        self.style.max_size.height = None;

        self.state.update(cx, |state, _| {
            state.options = self.options;
        });

        div()
            .id("list")
            .size_full()
            .refine_style(&self.style)
            .child(self.state.clone())
    }
}

#[cfg(test)]
mod measurement_tests {
    use super::*;
    use crate::list::ListItem;
    use gpui::{Element, TestAppContext};

    struct Delegate {
        counts: Vec<usize>,
    }

    impl ListDelegate for Delegate {
        type Item = ListItem;
        fn sections_count(&self, _: &App) -> usize {
            self.counts.len()
        }
        fn items_count(&self, section: usize, _: &App) -> usize {
            self.counts[section]
        }
        fn set_selected_index(
            &mut self,
            _: Option<IndexPath>,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) {
        }
        fn render_item(
            &mut self,
            index: IndexPath,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<ListItem> {
            (index.row < *self.counts.get(index.section)?)
                .then(|| ListItem::new(index.row).h(px(if index.row == 0 { 36. } else { 48. })))
        }
    }

    struct BounceList(Entity<ListState<Delegate>>);

    impl Render for BounceList {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(240.))
                .h(px(200.))
                .child(List::new(&self.0).scroll_bounce(true).size_full())
        }
    }

    #[gpui::test]
    fn scroll_bounce_list_accepts_a_reverse_wheel_during_return(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            BounceList(cx.new(|cx| ListState::new(Delegate { counts: vec![40] }, window, cx)))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let state = view.read_with(cx, |view, _| view.0.clone());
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
        let end = state.read_with(cx, |state, _| state.scroll_handle.offset().y);
        assert!(end < px(0.));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        wheel(cx, 2.);
        assert!(state.read_with(cx, |state, _| state.scroll_handle.offset().y) > end);
    }

    #[gpui::test]
    fn a_wheel_scroll_reveals_the_scrollbar(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            crate::Theme::set_scrollbar_mode(crate::scroll::ScrollbarMode::Scrolling, cx)
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            BounceList(cx.new(|cx| ListState::new(Delegate { counts: vec![40] }, window, cx)))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let state = view.read_with(cx, |view, _| view.0.clone());
        let offset = |cx: &mut gpui::VisualTestContext| {
            state.read_with(cx, |state, _| state.scroll_handle.offset().y)
        };
        // A hidden scrollbar leaves a press on its track to the list.
        let press_track = |cx: &mut gpui::VisualTestContext| {
            let before = offset(cx);
            cx.simulate_click(gpui::point(px(235.), px(190.)), gpui::Modifiers::default());
            offset(cx) != before
        };
        assert!(!press_track(cx));

        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(100.), px(100.)),
            delta: gpui::ScrollDelta::Lines(gpui::point(0., -1.)),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(offset(cx) < px(0.));
        assert!(press_track(cx));
    }

    #[gpui::test]
    fn moving_the_selection_past_the_viewport_reveals_the_scrollbar(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            crate::Theme::set_scrollbar_mode(crate::scroll::ScrollbarMode::Scrolling, cx)
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            BounceList(cx.new(|cx| ListState::new(Delegate { counts: vec![40] }, window, cx)))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let state = view.read_with(cx, |view, _| view.0.clone());
        let offset = |cx: &mut gpui::VisualTestContext| {
            state.read_with(cx, |state, _| state.scroll_handle.offset().y)
        };
        // Above the thumb, which is scrolled away from the top.
        let press_track = |cx: &mut gpui::VisualTestContext| {
            let before = offset(cx);
            cx.simulate_click(gpui::point(px(235.), px(10.)), gpui::Modifiers::default());
            offset(cx) != before
        };

        // The application scrolls: the scrollbar stays hidden.
        state.update_in(cx, |state, window, cx| {
            state.scroll_to_item(IndexPath::new(20), ScrollStrategy::Top, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(offset(cx) < px(0.));
        assert!(!press_track(cx));

        // The keyboard moves the selection to the last row.
        let before = offset(cx);
        state.update_in(cx, |state, window, cx| {
            state.on_action_select_last(&SelectLast, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(offset(cx) < before);
        assert!(press_track(cx));
    }

    #[gpui::test]
    fn extending_the_selection_past_the_viewport_reveals_the_scrollbar(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            crate::Theme::set_scrollbar_mode(crate::scroll::ScrollbarMode::Scrolling, cx)
        });
        for forward in [true, false] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                BounceList(cx.new(|cx| {
                    ListState::new(Delegate { counts: vec![40] }, window, cx).multiple(true)
                }))
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let state = view.read_with(cx, |view, _| view.0.clone());
            let offset = |cx: &mut gpui::VisualTestContext| {
                state.read_with(cx, |state, _| state.scroll_handle.offset().y)
            };
            // Above the thumb, which is scrolled away from the top.
            let press_track = |cx: &mut gpui::VisualTestContext| {
                let before = offset(cx);
                cx.simulate_click(gpui::point(px(235.), px(10.)), gpui::Modifiers::default());
                offset(cx) != before
            };

            // The application scrolls: the scrollbar stays hidden.
            state.update_in(cx, |state, window, cx| {
                state.scroll_to_item(IndexPath::new(20), ScrollStrategy::Top, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(offset(cx) < px(0.));
            assert!(!press_track(cx));

            // Shift+Down or Shift+Up moves the lead out of the viewport.
            state.update_in(cx, |state, window, cx| {
                state.set_selected_index(Some(IndexPath::new(20)), window, cx)
            });
            let before = offset(cx);
            for _ in 0..8 {
                state.update_in(cx, |state, window, cx| {
                    if forward {
                        state.on_action_extend_down(&ExtendSelectionDown, window, cx)
                    } else {
                        state.on_action_extend_up(&ExtendSelectionUp, window, cx)
                    }
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
            let after = offset(cx);
            assert!(if forward {
                after < before
            } else {
                after > before
            });
            assert!(press_track(cx), "forward: {forward}");
        }
    }

    #[gpui::test]
    fn scrolling_to_the_top_supersedes_a_pending_scroll(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(300.)),
            |window, cx| {
                let list = cx.new(|cx| ListState::new(Delegate { counts: vec![40] }, window, cx));
                list.update(cx, |list, cx| {
                    list.prepare_items_if_needed(window, cx);
                    // Queue a scroll to a row below the first screen.
                    list.scroll_to_item(IndexPath::new(20), ScrollStrategy::Top, window, cx);
                    assert!(list.deferred_scroll_to_index.is_some());

                    // A jump to the top applies right away, so the queued
                    // target must not be resolved on the next frame and scroll
                    // away from the top again.
                    list.scroll_to_item(IndexPath::default(), ScrollStrategy::Top, window, cx);
                    assert!(
                        list.deferred_scroll_to_index.is_none(),
                        "the jump to the top supersedes the pending scroll"
                    );
                });
                div()
            },
        );
    }

    struct HeightProbe {
        list: Entity<ListState<Delegate>>,
        hold: bool,
        height: std::rc::Rc<std::cell::Cell<Pixels>>,
    }

    impl Render for HeightProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let height = self.height.clone();
            div().w(px(240.)).child(
                div()
                    .on_prepaint(move |bounds, _, _| height.set(bounds.size.height))
                    .child(
                        List::new(&self.list)
                            .max_h(px(200.))
                            .hold_items_height(self.hold),
                    ),
            )
        }
    }

    #[gpui::test]
    fn hold_items_height_keeps_the_list_height_when_items_shrink(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for (hold, expected_short) in [(false, px(36.)), (true, px(200.))] {
            let height = std::rc::Rc::new(std::cell::Cell::new(px(0.)));
            let (view, cx) = cx.add_window_view({
                let height = height.clone();
                move |window, cx| HeightProbe {
                    list: cx.new(|cx| ListState::new(Delegate { counts: vec![40] }, window, cx)),
                    hold: false,
                    height,
                }
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(height.get(), px(200.), "a long list stops at max_h");

            view.update(cx, |view, cx| {
                view.hold = hold;
                view.list.update(cx, |list, cx| {
                    list.delegate.counts = vec![1];
                    cx.notify();
                })
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(height.get(), expected_short);

            if hold {
                view.update(cx, |view, cx| {
                    view.list.update(cx, |list, cx| {
                        list.reset_held_items_height();
                        cx.notify();
                    })
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert_eq!(height.get(), px(36.), "reset releases the held height");
            }
        }
    }

    #[gpui::test]
    fn a_search_selects_the_first_row_of_its_results(cx: &mut TestAppContext) {
        use crate::searchable_list::{SearchableVec, adapter::SearchableListAdapter};

        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(300.)),
            |window, cx| {
                let list = cx.new(|cx| {
                    let adapter = SearchableListAdapter::new(
                        SearchableVec::new(vec!["Rust", "Go", "Ruby"]),
                        |_, _, _, _| {},
                        |_, _, _| {},
                        |_, _| div().into_any_element(),
                    );
                    ListState::new(adapter, window, cx).searchable(true)
                });

                list.update(cx, |list, cx| {
                    // Seed the row cache as a first render would.
                    list.prepare_items_if_needed(window, cx);
                    assert_eq!(list.rows_cache.len(), 5);

                    // A search with no results leaves nothing selected, even
                    // though the previous rows are still in the cache.
                    list.set_query("zzz", window, cx);
                    assert_eq!(list.selected_index(), None, "no row is left to select");

                    // The empty result renders, then the next search selects
                    // the first row of its results so Enter can confirm it.
                    list.prepare_items_if_needed(window, cx);
                    assert_eq!(list.rows_cache.len(), 0);
                    list.set_query("ru", window, cx);
                    assert_eq!(
                        list.selected_index(),
                        Some(IndexPath::default()),
                        "the first match is selected"
                    );
                });

                div()
            },
        );
    }

    #[gpui::test]
    fn measures_an_existing_row_when_the_requested_item_is_absent(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(300.)),
            |window, cx| {
                let list = cx.new(|cx| ListState::new(Delegate { counts: vec![0, 2] }, window, cx));
                list.update(cx, |list, cx| {
                    for (requested, expected_height) in [
                        (IndexPath::default(), 36.),
                        (IndexPath::new(1).section(1), 48.),
                        (IndexPath::new(99).section(1), 36.),
                        (IndexPath::new(0).section(99), 36.),
                    ] {
                        list.set_item_to_measure_index(requested, window, cx);
                        list.prepare_items_if_needed(window, cx);
                        let position = list
                            .rows_cache
                            .position_of(&IndexPath::new(0).section(1))
                            .unwrap();
                        assert_eq!(
                            list.rows_cache.entries_sizes[position].height,
                            px(expected_height)
                        );
                        assert_eq!(list.item_to_measure_index, requested);
                    }
                    let requested = IndexPath::new(1).section(1);
                    list.set_item_to_measure_index(requested, window, cx);
                    // Filtering removes the requested row, then all rows, before restoring it.
                    for (counts, expected_height) in [
                        (vec![0, 2], Some(48.)),
                        (vec![0, 1], Some(36.)),
                        (vec![0, 0], None),
                        (vec![0, 2], Some(48.)),
                    ] {
                        list.delegate.counts = counts;
                        list.prepare_items_if_needed(window, cx);
                        if let Some(height) = expected_height {
                            let position = list
                                .rows_cache
                                .position_of(&IndexPath::new(0).section(1))
                                .unwrap();
                            assert_eq!(list.rows_cache.entries_sizes[position].height, px(height));
                        } else {
                            assert_eq!(list.rows_cache.items_count(), 0);
                            assert!(list.rows_cache.entries_sizes.is_empty());
                        }
                        assert_eq!(list.item_to_measure_index, requested);
                    }
                });
                div()
            },
        );
    }

    #[gpui::test]
    fn list_state_has_list_role(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(300.)),
            |window, cx| {
                let list = cx.new(|cx| ListState::new(Delegate { counts: vec![2] }, window, cx));
                list.update(cx, |list, cx| {
                    let element = list.render(window, cx).into_element();
                    assert_eq!(element.a11y_role(), Some(Role::List));
                });
                div()
            },
        );
    }

    struct SectionedDelegate {
        counts: Vec<usize>,
    }

    impl ListDelegate for SectionedDelegate {
        type Item = ListItem;
        fn sections_count(&self, _: &App) -> usize {
            self.counts.len()
        }
        fn items_count(&self, section: usize, _: &App) -> usize {
            self.counts[section]
        }
        fn set_selected_index(
            &mut self,
            _: Option<IndexPath>,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) {
        }
        fn render_item(
            &mut self,
            index: IndexPath,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<ListItem> {
            Some(ListItem::new(index.row))
        }
        fn render_section_header(
            &mut self,
            section: usize,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<impl IntoElement> {
            self.has_rows(section).then(|| div().h(px(24.)))
        }
        fn render_section_footer(
            &mut self,
            section: usize,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<impl IntoElement> {
            self.has_rows(section).then(|| div().h(px(16.)))
        }
    }

    impl SectionedDelegate {
        /// Empty sections are not rendered, so this delegate renders no
        /// header or footer for them.
        fn has_rows(&self, section: usize) -> bool {
            self.counts.get(section).copied().unwrap_or(0) > 0
        }
    }

    #[gpui::test]
    fn measures_section_chrome_from_a_section_that_renders(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(300.)),
            |window, cx| {
                for counts in [vec![0, 2], vec![2, 0]] {
                    let list = cx.new(|cx| {
                        ListState::new(
                            SectionedDelegate {
                                counts: counts.clone(),
                            },
                            window,
                            cx,
                        )
                    });
                    list.update(cx, |list, cx| {
                        list.prepare_items_if_needed(window, cx);
                        let section = counts.iter().position(|count| *count > 0).unwrap();
                        for (entry, expected) in [
                            (RowEntry::SectionHeader(section), px(24.)),
                            (RowEntry::SectionFooter(section), px(16.)),
                        ] {
                            let position = list
                                .rows_cache
                                .entities
                                .iter()
                                .position(|row| *row == entry)
                                .unwrap_or_else(|| panic!("{counts:?} renders {entry:?}"));
                            assert_eq!(
                                list.rows_cache.entries_sizes[position].height, expected,
                                "{counts:?} measures {entry:?}"
                            );
                        }
                    });
                }
                div()
            },
        );
    }

    #[gpui::test]
    fn list_rows_are_numbered_across_sections(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(300.)),
            |window, cx| {
                let list = cx.new(|cx| ListState::new(Delegate { counts: vec![2, 3] }, window, cx));
                list.update(cx, |list, cx| {
                    list.prepare_items_if_needed(window, cx);
                    for (index, position) in [
                        (IndexPath::new(0), 0),
                        (IndexPath::new(1), 1),
                        (IndexPath::new(0).section(1), 2),
                        (IndexPath::new(2).section(1), 4),
                    ] {
                        let element = list.render_list_item(index, window, cx).into_element();
                        let mut node = gpui::accesskit::Node::new(element.a11y_role().unwrap());
                        element.write_a11y_info(&mut node);
                        assert_eq!(
                            node.position_in_set(),
                            Some(position),
                            "position of {index}"
                        );
                        assert_eq!(node.size_of_set(), Some(5), "set size for {index}");
                    }
                });
                div()
            },
        );
    }
}

#[cfg(test)]
mod variable_item_height_tests {
    use std::{cell::RefCell, collections::BTreeMap};

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::list::ListItem;

    /// Items of the given heights, or with content that wraps, between a 24px
    /// header and a 16px footer.
    struct Rows {
        heights: Vec<Vec<f32>>,
        variable: bool,
        wraps: bool,
        rendered: usize,
        /// The top and bottom of each item as drawn.
        drawn: Rc<RefCell<BTreeMap<(usize, usize), (f32, f32)>>>,
    }

    impl Rows {
        fn new(heights: Vec<Vec<f32>>, variable: bool) -> Self {
            Self {
                heights,
                variable,
                wraps: false,
                rendered: 0,
                drawn: Rc::default(),
            }
        }
    }

    impl ListDelegate for Rows {
        type Item = ListItem;

        fn sections_count(&self, _: &App) -> usize {
            self.heights.len()
        }

        fn items_count(&self, section: usize, _: &App) -> usize {
            self.heights[section].len()
        }

        fn variable_item_height(&self, _: &App) -> bool {
            self.variable
        }

        fn render_item(
            &mut self,
            ix: IndexPath,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<ListItem> {
            self.rendered += 1;
            let height = self.heights[ix.section][ix.row];
            let drawn = self.drawn.clone();
            Some(
                ListItem::new(ix).p_0().child(
                    div()
                        .map(|this| match self.wraps {
                            true => this
                                .flex()
                                .flex_wrap()
                                .children((0..6).map(|_| div().w(px(100.)).h(px(height)))),
                            false => this.h(px(height)),
                        })
                        .on_prepaint(move |bounds, _, _| {
                            drawn.borrow_mut().insert(
                                (ix.section, ix.row),
                                (bounds.top().as_f32(), bounds.bottom().as_f32()),
                            );
                        }),
                ),
            )
        }

        fn render_section_header(
            &mut self,
            _: usize,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<impl IntoElement> {
            Some(div().h(px(24.)))
        }

        fn render_section_footer(
            &mut self,
            _: usize,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<impl IntoElement> {
            Some(div().h(px(16.)))
        }

        fn set_selected_index(
            &mut self,
            _: Option<IndexPath>,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) {
        }
    }

    struct Harness {
        list: Entity<ListState<Rows>>,
        width: f32,
        height: f32,
        padding_y: f32,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(self.width))
                .h(px(self.height))
                .child(List::new(&self.list).px(px(10.)).py(px(self.padding_y)))
        }
    }

    /// Open a window on a list that `prepare` changes before it is first drawn.
    fn open(
        rows: Rows,
        height: f32,
        cx: &mut TestAppContext,
        prepare: impl FnOnce(&mut ListState<Rows>, &mut Window, &mut Context<ListState<Rows>>),
    ) -> (
        Entity<Harness>,
        Entity<ListState<Rows>>,
        &mut VisualTestContext,
    ) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| Harness {
            list: cx.new(|cx| {
                let mut list = ListState::new(rows, window, cx);
                prepare(&mut list, window, cx);
                list
            }),
            width: 400.,
            height,
            padding_y: 0.,
        });
        let list = view.read_with(cx, |view, _| view.list.clone());
        (view, list, cx)
    }

    /// Make a change, and return where the one frame drawn next has each item.
    fn draw(
        list: &Entity<ListState<Rows>>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut ListState<Rows>, &mut Window, &mut Context<ListState<Rows>>),
    ) -> BTreeMap<(usize, usize), (f32, f32)> {
        cx.update(|window, cx| {
            let drawn = list.update(cx, |list, cx| {
                change(list, window, cx);
                list.delegate.drawn.clone()
            });
            drawn.borrow_mut().clear();
            window.refresh();
            window.draw(cx).clear(cx);
            drawn.take()
        })
    }

    /// Draw the next `frames`, in which a long list goes on measuring.
    fn settle(
        frames: usize,
        list: &Entity<ListState<Rows>>,
        cx: &mut VisualTestContext,
    ) -> BTreeMap<(usize, usize), (f32, f32)> {
        let mut drawn = BTreeMap::new();
        for _ in 0..frames {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            drawn = draw(list, cx, |_, _, _| {});
        }
        drawn
    }

    /// Each item of the one section starts where the one before it ends.
    fn assert_stacked(drawn: &BTreeMap<(usize, usize), (f32, f32)>) {
        let places = drawn.iter().collect::<Vec<_>>();
        for pair in places.windows(2) {
            assert!((pair[0].1.1 - pair[1].1.0).abs() < 1., "{pair:?}");
        }
    }

    /// The items are stacked, and `row` is whole within the view.
    fn assert_in_view(drawn: &BTreeMap<(usize, usize), (f32, f32)>, row: usize, height: f32) {
        assert_stacked(drawn);
        let Some((top, bottom)) = drawn.get(&(0, row)).copied() else {
            panic!("row {row} is not drawn, only {:?}", drawn.keys());
        };
        assert!(
            top >= -1. && bottom <= height + 1.,
            "row {row} is at {top}..{bottom}"
        );
    }

    /// Scroll up by 17px a frame. The items in view move by just that, and
    /// `row` comes into view on the way.
    fn assert_scrolls_up_to(
        row: usize,
        list: &Entity<ListState<Rows>>,
        cx: &mut VisualTestContext,
    ) {
        let mut drawn = draw(list, cx, |_, _, _| {});
        let mut jumps = vec![];
        for frame in 0..200 {
            let next = draw(list, cx, |list, _, _| {
                let handle = list.scroll_handle.base_handle();
                handle.set_offset(handle.offset() + gpui::point(px(0.), px(17.)));
            });
            assert_stacked(&next);
            let moved = next
                .iter()
                .find_map(|(ix, place)| Some(place.0 - drawn.get(ix)?.0))
                .expect("an item stays in view");
            if (moved - 17.).abs() >= 1. {
                jumps.push((frame, moved));
            }
            drawn = next;
        }
        assert!(jumps.is_empty(), "not by 17px in these frames: {jumps:?}");
        assert!(drawn.keys().next() < Some(&(0, row)), "{row} not reached");
    }

    fn mixed(count: usize) -> Vec<f32> {
        (0..count).map(|ix| 20. * (ix % 3 + 1) as f32).collect()
    }

    #[gpui::test]
    fn each_item_takes_its_own_height_across_sections(cx: &mut TestAppContext) {
        let heights = vec![vec![36., 80., 48.], vec![], vec![120., 36.]];
        let (_, list, cx) = open(Rows::new(heights, true), 600., cx, |_, _, _| {});
        let drawn = settle(2, &list, cx);
        assert_eq!(
            drawn.into_iter().collect::<Vec<_>>(),
            [
                ((0, 0), (24., 60.)),
                ((0, 1), (60., 140.)),
                ((0, 2), (140., 188.)),
                // The footer of a section, then the header of the next one.
                ((2, 0), (228., 348.)),
                ((2, 1), (348., 384.)),
            ]
        );
    }

    #[gpui::test]
    fn one_item_is_measured_by_default(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(300.)),
            |window, cx| {
                let rows = Rows::new(vec![mixed(500)], false);
                let list = cx.new(|cx| ListState::new(rows, window, cx));
                list.update(cx, |list, cx| {
                    // Even with a size, as after turning the option off.
                    list.drawn_items_size = Some(size(px(300.), px(300.)));
                    list.prepare_items_if_needed(window, cx);
                    assert_eq!(list.delegate.rendered, 1);
                    assert_eq!(list.item_heights_for_test(), [20.; 500]);
                });
                div()
            },
        );
    }

    #[gpui::test]
    fn scrolling_and_the_keyboard_find_items_of_any_height(cx: &mut TestAppContext) {
        let (_, list, cx) = open(Rows::new(vec![mixed(300)], true), 200., cx, |_, _, _| {});
        settle(16, &list, cx);
        list.read_with(cx, |list, _| {
            assert_eq!(list.item_heights_for_test(), mixed(300))
        });

        for row in [1, 150, 299, 40] {
            let drawn = draw(&list, cx, |list, window, cx| {
                list.delegate.rendered = 0;
                list.scroll_to_item(IndexPath::new(row), ScrollStrategy::Top, window, cx)
            });
            assert_in_view(&drawn, row, 200.);
            let rendered = list.read_with(cx, |list, _| list.delegate.rendered);
            assert!(
                rendered < 60,
                "scrolling to {row} rendered {rendered} items"
            );
        }

        let drawn = draw(&list, cx, |list, window, cx| {
            list.on_action_select_last(&SelectLast, window, cx)
        });
        assert_in_view(&drawn, 299, 200.);
        for row in (285..299).rev() {
            let drawn = draw(&list, cx, |list, window, cx| {
                list.on_action_select_prev(&SelectUp, window, cx)
            });
            assert_in_view(&drawn, row, 200.);
        }
    }

    #[gpui::test]
    fn page_keys_move_by_the_items_that_fit(cx: &mut TestAppContext) {
        let rows = Rows::new(vec![mixed(9), vec![], mixed(9)], true);
        let (view, list, cx) = open(rows, 220., cx, |_, _, _| {});
        view.update(cx, |view, cx| {
            view.padding_y = 10.;
            cx.notify();
        });
        settle(2, &list, cx);
        cx.update(|window, cx| list.update(cx, |list, cx| list.focus(window, cx)));
        let mut press = |key: &str| {
            cx.simulate_keystrokes(key);
            let ix = list.read_with(cx, |list, _| list.selected_index());
            ix.map(|ix| (ix.section, ix.row))
        };

        for ix in [(0, 0), (0, 4), (0, 8), (2, 3), (2, 7), (2, 8), (2, 8)] {
            assert_eq!(press("pagedown"), Some(ix));
        }
        for ix in [(2, 3), (2, 0), (0, 6), (0, 2), (0, 0), (0, 0)] {
            assert_eq!(press("pageup"), Some(ix));
        }
    }

    /// The first frame does not know where the items wrap yet, so the item it
    /// scrolls to is found again once they are measured at the list's width.
    #[gpui::test]
    fn a_list_opens_scrolled_to_an_item(cx: &mut TestAppContext) {
        let mut rows = Rows::new(vec![mixed(300)], true);
        rows.wraps = true;
        let (_, list, cx) = open(rows, 200., cx, |list, window, cx| {
            list.scroll_to_item(IndexPath::new(200), ScrollStrategy::Top, window, cx)
        });
        for _ in 0..16 {
            assert_in_view(&settle(1, &list, cx), 200, 200.);
        }
    }

    #[gpui::test]
    fn items_wrap_at_the_width_of_the_list(cx: &mut TestAppContext) {
        let mut rows = Rows::new(vec![vec![20.; 4]], true);
        rows.wraps = true;
        let (view, list, cx) = open(rows, 400., cx, |_, _, _| {});
        // Six boxes of 100px, inside 10px of padding on both sides.
        for (width, height) in [(320., 40.), (310., 60.), (210., 120.), (400., 40.)] {
            view.update(cx, |view, cx| {
                view.width = width;
                cx.notify();
            });
            settle(2, &list, cx);
            list.read_with(cx, |list, _| {
                assert_eq!(list.item_heights_for_test(), [height; 4], "at {width}px")
            });
        }
    }

    #[gpui::test]
    fn an_item_that_changes_is_measured_when_drawn(cx: &mut TestAppContext) {
        let (_, list, cx) = open(
            Rows::new(vec![vec![40.; 100]], true),
            200.,
            cx,
            |_, _, _| {},
        );
        settle(8, &list, cx);

        // One in view, and one in a part of the list measured before.
        let drawn = draw(&list, cx, |list, _, _| {
            list.delegate_mut().heights[0][1] = 90.;
            list.delegate_mut().heights[0][70] = 90.;
        });
        assert_eq!(drawn[&(0, 1)], (64., 154.));
        assert_in_view(&drawn, 1, 200.);

        let drawn = draw(&list, cx, |list, window, cx| {
            list.scroll_to_item(IndexPath::new(70), ScrollStrategy::Top, window, cx)
        });
        let (top, bottom) = drawn[&(0, 70)];
        assert_eq!(bottom - top, 90.);
        assert_in_view(&drawn, 70, 200.);
    }

    /// Open a list of 300 measured items, scrolled to one in the middle.
    fn open_scrolled(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Harness>,
        Entity<ListState<Rows>>,
        &mut VisualTestContext,
    ) {
        let rows = Rows::new(vec![mixed(300)], true);
        let (view, list, cx) = open(rows, 400., cx, |list, window, cx| {
            list.scroll_to_item(IndexPath::new(150), ScrollStrategy::Top, window, cx)
        });
        settle(16, &list, cx);
        (view, list, cx)
    }

    #[gpui::test]
    fn scrolling_up_is_even_after_all_items_change(cx: &mut TestAppContext) {
        let (_, list, cx) = open_scrolled(cx);
        assert_stacked(&draw(&list, cx, |list, _, _| {
            list.delegate_mut().heights[0].reverse()
        }));
        assert_scrolls_up_to(100, &list, cx);
    }

    #[gpui::test]
    fn scrolling_up_is_even_after_an_item_out_of_view_changes(cx: &mut TestAppContext) {
        let (view, list, cx) = open_scrolled(cx);
        for (heights, padding_y) in [
            (vec![97.], 0.),
            // Lower than one step, so more items enter with it.
            (vec![5.], 0.),
            (vec![5., 97., 5.], 0.),
            // It is in view under the padding first.
            (vec![97.], 30.),
            (vec![5.], 30.),
        ] {
            view.update(cx, |view, _| view.padding_y = padding_y);
            draw(&list, cx, |list, window, cx| {
                list.scroll_to_item(IndexPath::new(200), ScrollStrategy::Top, window, cx)
            });
            draw(&list, cx, |list, window, cx| {
                list.scroll_to_item(IndexPath::new(150), ScrollStrategy::Top, window, cx)
            });
            draw(&list, cx, |list, _, _| {
                list.delegate_mut().heights[0][120..120 + heights.len()].copy_from_slice(&heights)
            });
            assert_scrolls_up_to(120, &list, cx);
            settle(16, &list, cx);
        }
    }

    #[gpui::test]
    fn items_out_of_view_are_measured_again_after_a_change(cx: &mut TestAppContext) {
        let (_, list, cx) = open_scrolled(cx);
        let changed = mixed(300).iter().map(|height| height + 30.).collect();
        draw(&list, cx, |list, _, _| {
            list.delegate_mut().heights = vec![changed]
        });
        settle(16, &list, cx);
        list.read_with(cx, |list, _| {
            assert_eq!(list.item_heights_for_test(), list.delegate.heights[0])
        });
    }

    /// An item in view that changes keeps its top, also when the list was
    /// just scrolled up to it.
    #[gpui::test]
    fn an_item_in_view_grows_downwards(cx: &mut TestAppContext) {
        let (_, list, cx) = open_scrolled(cx);
        let before = draw(&list, cx, |list, _, _| {
            let handle = list.scroll_handle.base_handle();
            handle.set_offset(handle.offset() + gpui::point(px(0.), px(17.)));
        });
        for nth in [0, 2] {
            let (&(_, row), &(top, bottom)) = before.iter().nth(nth).unwrap();
            let drawn = draw(&list, cx, |list, _, _| {
                list.delegate_mut().heights[0][row] += 50.
            });
            assert_eq!(drawn[&(0, row)], (top, bottom + 50.));
            assert_stacked(&drawn);
            let drawn = draw(&list, cx, |list, _, _| {
                list.delegate_mut().heights[0][row] -= 50.
            });
            assert_eq!(drawn, before);
        }
    }

    #[gpui::test]
    fn the_first_frame_has_the_height_of_each_item(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        let rows = Rows::new(vec![vec![30., 90., 30., 90., 30.]], true);
        let drawn = rows.drawn.clone();
        window.draw(
            gpui::point(px(0.), px(0.)),
            size(px(300.), px(400.)),
            |window, cx| {
                let list = cx.new(|cx| ListState::new(rows, window, cx));
                div().w(px(300.)).h(px(400.)).child(List::new(&list))
            },
        );
        let drawn = drawn.take();
        assert_eq!(drawn.len(), 5);
        assert_stacked(&drawn);
    }
}

#[cfg(test)]
mod search_tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::list::ListItem;

    /// Shows the query of the last search that finished.
    #[derive(Default)]
    struct SlowSearch {
        shown: String,
    }

    impl ListDelegate for SlowSearch {
        type Item = ListItem;

        fn items_count(&self, _: usize, _: &App) -> usize {
            1
        }

        fn perform_search(
            &mut self,
            query: &str,
            _: &mut Window,
            cx: &mut Context<ListState<Self>>,
        ) -> Task<()> {
            let query = query.to_string();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                _ = this.update(cx, |this, _| this.delegate_mut().shown = query);
            })
        }

        fn render_item(
            &mut self,
            ix: IndexPath,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<ListItem> {
            Some(ListItem::new(ix.row))
        }

        fn set_selected_index(
            &mut self,
            _: Option<IndexPath>,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) {
        }
    }

    #[gpui::test]
    fn going_back_to_the_previous_query_searches_it_again(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        let list = cx.update(|window, cx| {
            cx.new(|cx| ListState::new(SlowSearch::default(), window, cx).searchable(true))
        });
        let search = |query: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let input = list.read(cx).query_input.clone();
                input.update(cx, |input, cx| input.replace_all(query, window, cx));
            });
            cx.run_until_parked();
        };
        let shown = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_secs(1));
            list.read_with(cx, |list, _| list.delegate().shown.clone())
        };

        search("ru", cx);
        assert_eq!(shown(cx), "ru");

        // Back to "ru" before the search for "rus" finishes.
        search("rus", cx);
        search("ru", cx);
        assert_eq!(shown(cx), "ru");
    }

    /// Its rows are those of the last search that finished.
    struct RemoteSearch {
        rows: Vec<&'static str>,
        selected: Option<IndexPath>,
    }

    impl ListDelegate for RemoteSearch {
        type Item = ListItem;

        fn items_count(&self, _: usize, _: &App) -> usize {
            self.rows.len()
        }

        fn is_item_disabled(&self, ix: IndexPath, _: &App) -> bool {
            self.rows[ix.row] == "disabled"
        }

        fn perform_search(
            &mut self,
            query: &str,
            _: &mut Window,
            cx: &mut Context<ListState<Self>>,
        ) -> Task<()> {
            let rows = match query {
                "rus" | "rust" => vec!["disabled", "rustc", "rustup"],
                "rustup" => vec!["rustup"],
                _ => vec![],
            };
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                _ = this.update(cx, |this, _| this.delegate_mut().rows = rows);
            })
        }

        fn render_item(
            &mut self,
            ix: IndexPath,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Option<ListItem> {
            Some(ListItem::new(ix.row))
        }

        fn set_selected_index(
            &mut self,
            ix: Option<IndexPath>,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) {
            self.selected = ix;
        }
    }

    /// Enter confirms the first match, also when the matches come after the query.
    #[gpui::test]
    fn the_first_match_is_highlighted_once_a_search_finishes(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        let list = cx.update(|window, cx| {
            let delegate = RemoteSearch {
                rows: vec![],
                selected: None,
            };
            cx.new(|cx| ListState::new(delegate, window, cx).searchable(true))
        });
        let search = |query: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                list.update(cx, |list, cx| list.set_query(query, window, cx));
            });
            cx.run_until_parked();
        };
        let selected = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_secs(1));
            list.read_with(cx, |list, _| {
                assert_eq!(list.delegate().selected, list.selected_index());
                list.selected_index().map(|ix| ix.row)
            })
        };

        // From no rows at all, past a disabled one.
        search("rust", cx);
        assert_eq!(selected(cx), Some(1));
        // To fewer rows than were shown while searching.
        search("rustup", cx);
        assert_eq!(selected(cx), Some(0));
        search("nothing", cx);
        assert_eq!(selected(cx), None);

        // A row chosen while the search runs stays chosen.
        search("rust", cx);
        assert_eq!(selected(cx), Some(1));
        search("rus", cx);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.select_item(IndexPath::new(2), window, cx)
            });
        });
        assert_eq!(selected(cx), Some(2));
        // Unless it is not there any more.
        search("rustup", cx);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.select_item(IndexPath::new(2), window, cx)
            });
        });
        assert_eq!(selected(cx), Some(0));

        search("nothing", cx);
        assert_eq!(selected(cx), None);
        search("rust", cx);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.set_selected_index(Some(IndexPath::new(2)), window, cx)
            });
        });
        assert_eq!(selected(cx), Some(2));
    }
}

#[cfg(all(test, feature = "test-support"))]
mod multiple_selection_tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{Modifiers, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext};

    use super::*;
    use crate::{SelectionChange, list::ListItem};

    struct SelectDelegate {
        /// The ids of each section, as the current search shows them.
        sections: Vec<Vec<u64>>,
        all: Vec<Vec<u64>>,
        keyed: bool,
        /// The ids of items that cannot be selected.
        disabled: Vec<u64>,
        /// The last index given to `set_selected_index`.
        selected_index: Option<IndexPath>,
    }

    impl SelectDelegate {
        fn new(counts: &[usize], keyed: bool) -> Self {
            let mut id = 0;
            let sections: Vec<Vec<u64>> = counts
                .iter()
                .map(|count| {
                    (0..*count)
                        .map(|_| {
                            id += 1;
                            id
                        })
                        .collect()
                })
                .collect();
            Self {
                all: sections.clone(),
                sections,
                keyed,
                disabled: Vec::new(),
                selected_index: None,
            }
        }

        fn disabled(mut self, ids: &[u64]) -> Self {
            self.disabled = ids.to_vec();
            self
        }
    }

    impl ListDelegate for SelectDelegate {
        type Item = ListItem;

        fn sections_count(&self, _: &App) -> usize {
            self.sections.len()
        }

        fn items_count(&self, section: usize, _: &App) -> usize {
            self.sections[section].len()
        }

        fn item_key(&self, ix: IndexPath, _: &App) -> Option<SelectionKey> {
            if !self.keyed {
                return None;
            }
            let id = *self.sections.get(ix.section)?.get(ix.row)?;
            Some(SelectionKey::from(id))
        }

        fn is_item_disabled(&self, ix: IndexPath, _: &App) -> bool {
            self.sections
                .get(ix.section)
                .and_then(|ids| ids.get(ix.row))
                .is_some_and(|id| self.disabled.contains(id))
        }

        /// "even" keeps the even ids; anything else shows every id.
        fn perform_search(
            &mut self,
            query: &str,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) -> Task<()> {
            self.sections = self
                .all
                .iter()
                .map(|ids| {
                    ids.iter()
                        .copied()
                        .filter(|id| query != "even" || id % 2 == 0)
                        .collect()
                })
                .collect();
            Task::ready(())
        }

        fn render_item(
            &mut self,
            ix: IndexPath,
            _: &mut Window,
            cx: &mut Context<ListState<Self>>,
        ) -> Option<ListItem> {
            let disabled = self.is_item_disabled(ix, cx);
            Some(ListItem::new(ix.row).h(px(24.)).disabled(disabled))
        }

        fn set_selected_index(
            &mut self,
            ix: Option<IndexPath>,
            _: &mut Window,
            _: &mut Context<ListState<Self>>,
        ) {
            self.selected_index = ix;
        }
    }

    #[derive(Default)]
    struct Events {
        confirmed: Vec<IndexPath>,
        selection_changes: usize,
    }

    struct SelectList {
        list: Entity<ListState<SelectDelegate>>,
        _subscriptions: Vec<Subscription>,
    }

    impl Render for SelectList {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(300.))
                .h(px(400.))
                .child(List::new(&self.list).size_full())
        }
    }

    fn open_list(
        cx: &mut TestAppContext,
        delegate: SelectDelegate,
        multiple: bool,
    ) -> (
        Entity<ListState<SelectDelegate>>,
        Rc<RefCell<Events>>,
        &mut VisualTestContext,
    ) {
        cx.update(crate::init);
        let events = Rc::new(RefCell::new(Events::default()));
        let (view, cx) = cx.add_window_view({
            let events = events.clone();
            move |window, cx| {
                let list = cx.new(|cx| ListState::new(delegate, window, cx).multiple(multiple));
                let selection_events = list.read(cx).selection_events().clone();
                let _subscriptions = vec![
                    cx.subscribe(&list, {
                        let events = events.clone();
                        move |_, _, event: &ListEvent, _| {
                            if let ListEvent::Confirm(ix) = event {
                                events.borrow_mut().confirmed.push(*ix);
                            }
                        }
                    }),
                    cx.subscribe(&selection_events, {
                        let events = events.clone();
                        move |_, _, _: &SelectionChange, _| {
                            events.borrow_mut().selection_changes += 1
                        }
                    }),
                ];
                SelectList {
                    list,
                    _subscriptions,
                }
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let list = view.read_with(cx, |view, _| view.list.clone());
        (list, events, cx)
    }

    fn item(section: usize, row: usize) -> IndexPath {
        IndexPath::new(row).section(section)
    }

    fn click(cx: &mut VisualTestContext, ix: IndexPath, modifiers: Modifiers, click_count: usize) {
        let id = gpui::ElementId::Name(format!("list-item-{ix}").into());
        let position = cx
            .update(|window, _| gpui_base::test_support::find(window, &[], &id))
            .expect("the item is painted")
            .bounds()
            .center();
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers,
            click_count,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn selected(
        cx: &mut VisualTestContext,
        list: &Entity<ListState<SelectDelegate>>,
    ) -> Vec<IndexPath> {
        list.read_with(cx, |list, cx| list.selected_indices(cx))
    }

    #[gpui::test]
    fn a_click_selects_without_confirming_and_a_double_click_confirms(cx: &mut TestAppContext) {
        let (list, events, cx) = open_list(cx, SelectDelegate::new(&[4], false), true);
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));

        click(cx, item(0, 1), Modifiers::default(), 1);
        click(cx, item(0, 3), secondary, 1);
        assert_eq!(selected(cx, &list), vec![item(0, 1), item(0, 3)]);
        assert!(events.borrow().confirmed.is_empty(), "a click only selects");

        click(cx, item(0, 2), Modifiers::default(), 1);
        click(cx, item(0, 2), Modifiers::default(), 2);
        assert_eq!(events.borrow().confirmed, vec![item(0, 2)]);
        assert_eq!(selected(cx, &list), vec![item(0, 2)]);

        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.on_action_confirm(&Confirm { secondary: false }, window, cx)
            })
        });
        assert_eq!(
            events.borrow().confirmed,
            vec![item(0, 2), item(0, 2)],
            "Enter confirms the lead"
        );
    }

    #[gpui::test]
    fn ranges_run_across_sections(cx: &mut TestAppContext) {
        let (list, _, cx) = open_list(cx, SelectDelegate::new(&[2, 0, 3], false), true);

        click(cx, item(0, 1), Modifiers::default(), 1);
        click(cx, item(2, 1), Modifiers::shift(), 1);
        assert_eq!(
            selected(cx, &list),
            vec![item(0, 1), item(2, 0), item(2, 1)],
            "the empty section is skipped"
        );

        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.on_action_extend_down(&ExtendSelectionDown, window, cx);
                list.on_action_extend_down(&ExtendSelectionDown, window, cx);
            })
        });
        assert_eq!(
            selected(cx, &list),
            vec![item(0, 1), item(2, 0), item(2, 1), item(2, 2)],
            "Shift+Down stops at the last item"
        );

        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.on_action_select_all(&SelectAll, window, cx)
            })
        });
        assert_eq!(selected(cx, &list).len(), 5);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| list.on_action_cancel(&Cancel, window, cx))
        });
        assert!(
            selected(cx, &list).is_empty(),
            "Escape clears the selection"
        );
    }

    #[gpui::test]
    fn keyed_items_keep_their_selection_through_a_search(cx: &mut TestAppContext) {
        // Ids 1..=6 in two sections: [1, 2, 3] and [4, 5, 6].
        let (list, _, cx) = open_list(cx, SelectDelegate::new(&[3, 3], true), true);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.set_selected_indices([item(0, 1), item(1, 0), item(1, 2)], window, cx);
                list.set_query("even", window, cx);
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // The search shows [2] and [4, 6]: ids 2, 4 and 6 are still selected.
        assert_eq!(
            selected(cx, &list),
            vec![item(0, 0), item(1, 0), item(1, 1)]
        );
        assert_eq!(list.read_with(cx, |list, _| list.selected_index()), None);

        // Without keys the selection would point at other items, so a
        // search clears it.
        let (list, _, cx) = open_list(cx, SelectDelegate::new(&[3, 3], false), true);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.set_selected_indices([item(0, 1)], window, cx);
                list.set_query("even", window, cx);
            })
        });
        assert!(selected(cx, &list).is_empty());
    }

    #[gpui::test]
    fn selection_events_fire_only_when_the_selection_changes(cx: &mut TestAppContext) {
        let (list, events, cx) = open_list(cx, SelectDelegate::new(&[5], false), true);

        click(cx, item(0, 0), Modifiers::default(), 1);
        click(cx, item(0, 0), Modifiers::default(), 1);
        assert_eq!(events.borrow().selection_changes, 1);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.set_selected_indices([item(0, 1), item(0, 2)], window, cx);
                list.set_selected_indices([item(0, 1), item(0, 2)], window, cx);
                list.on_action_select_all(&SelectAll, window, cx);
                list.on_action_select_all(&SelectAll, window, cx);
            })
        });
        assert_eq!(events.borrow().selection_changes, 3);
    }

    #[gpui::test]
    fn a_double_click_confirms_only_that_item_whatever_the_modifiers(cx: &mut TestAppContext) {
        let (list, events, cx) = open_list(cx, SelectDelegate::new(&[4], false), true);
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
        let delegate_index = |cx: &mut VisualTestContext| {
            list.read_with(cx, |list, _| list.delegate().selected_index)
        };

        click(cx, item(0, 0), Modifiers::default(), 1);
        click(cx, item(0, 2), secondary, 1);
        click(cx, item(0, 2), secondary, 2);
        assert_eq!(selected(cx, &list), vec![item(0, 2)]);
        assert_eq!(events.borrow().confirmed, vec![item(0, 2)]);

        // Deselecting the lead leaves nothing for Enter to confirm, and the
        // delegate is not told it is selected.
        click(cx, item(0, 0), secondary, 1);
        click(cx, item(0, 2), secondary, 1);
        assert_eq!(selected(cx, &list), vec![item(0, 0)]);
        assert_eq!(delegate_index(cx), None);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.on_action_confirm(&Confirm { secondary: false }, window, cx)
            })
        });
        assert_eq!(events.borrow().confirmed, vec![item(0, 2)]);

        click(cx, item(0, 2), secondary, 1);
        assert_eq!(delegate_index(cx), Some(item(0, 2)));
    }

    #[gpui::test]
    fn a_search_without_keys_also_forgets_the_anchor(cx: &mut TestAppContext) {
        let (list, _, cx) = open_list(cx, SelectDelegate::new(&[6], false), true);
        click(cx, item(0, 4), Modifiers::default(), 1);
        cx.update(|window, cx| list.update(cx, |list, cx| list.set_query("even", window, cx)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(selected(cx, &list).is_empty());

        // Shift-click in the results starts a new range at the clicked item.
        click(cx, item(0, 1), Modifiers::shift(), 1);
        assert_eq!(selected(cx, &list), vec![item(0, 1)]);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.on_action_extend_down(&ExtendSelectionDown, window, cx)
            })
        });
        assert_eq!(selected(cx, &list), vec![item(0, 1), item(0, 2)]);
    }

    #[gpui::test]
    fn a_single_selection_list_still_confirms_on_click(cx: &mut TestAppContext) {
        let (list, events, cx) = open_list(cx, SelectDelegate::new(&[3], true), false);

        click(cx, item(0, 2), Modifiers::shift(), 1);
        assert_eq!(events.borrow().confirmed, vec![item(0, 2)]);
        assert_eq!(selected(cx, &list), vec![item(0, 2)]);
        assert_eq!(events.borrow().selection_changes, 0);
    }

    /// A disabled item is never selected: a Shift range or Select All that
    /// spans it leaves it out, as `NSTableView` leaves out a row that cannot
    /// be selected, and the arrow keys pass over it.
    #[gpui::test]
    fn a_disabled_item_is_never_selected(cx: &mut TestAppContext) {
        // Ids start at 1, so id 3 is the third item.
        let delegate = SelectDelegate::new(&[5], false).disabled(&[3]);
        let (list, events, cx) = open_list(cx, delegate, true);
        let act = |cx: &mut VisualTestContext,
                   f: &dyn Fn(
            &mut ListState<SelectDelegate>,
            &mut Window,
            &mut Context<ListState<SelectDelegate>>,
        )| {
            cx.update(|window, cx| list.update(cx, |list, cx| f(list, window, cx)));
            list.read_with(cx, |list, cx| list.selected_indices(cx))
        };

        click(cx, item(0, 0), Modifiers::default(), 1);
        click(cx, item(0, 3), Modifiers::shift(), 1);
        assert_eq!(
            selected(cx, &list),
            vec![item(0, 0), item(0, 1), item(0, 3)],
            "the Shift range skips it"
        );

        // Every enabled item is selected, so Select All changes nothing a
        // user can see.
        click(cx, item(0, 4), Modifiers::shift(), 1);
        let before = events.borrow().selection_changes;
        assert_eq!(
            act(cx, &|list, window, cx| list
                .on_action_select_all(&SelectAll, window, cx)),
            vec![item(0, 0), item(0, 1), item(0, 3), item(0, 4)]
        );
        assert_eq!(events.borrow().selection_changes, before);

        act(cx, &|list, window, cx| {
            list.set_selected_index(Some(item(0, 1)), window, cx)
        });
        assert_eq!(
            act(cx, &|list, window, cx| list.on_action_extend_down(
                &ExtendSelectionDown,
                window,
                cx
            )),
            vec![item(0, 1), item(0, 3)],
            "Shift+Down passes over it"
        );
        assert_eq!(
            act(cx, &|list, window, cx| list
                .on_action_select_prev(&SelectUp, window, cx)),
            vec![item(0, 1)],
            "Up passes over it"
        );

        act(cx, &|list, window, cx| {
            list.set_selected_indices([item(0, 2)], window, cx)
        });
        assert!(selected(cx, &list).is_empty(), "nor can code select it");
    }

    /// Home and End go to the first and last items that can be selected,
    /// across sections, as in a list box.
    #[gpui::test]
    fn home_and_end_select_the_first_and_last_enabled_items(cx: &mut TestAppContext) {
        // Ids 1 and 2 are in the first section, 3 to 5 in the last.
        let delegate = SelectDelegate::new(&[2, 0, 3], false).disabled(&[1, 5]);
        let (list, _, cx) = open_list(cx, delegate, false);
        cx.update(|window, cx| list.update(cx, |list, cx| list.focus(window, cx)));

        cx.simulate_keystrokes("end");
        assert_eq!(selected(cx, &list), vec![item(2, 1)]);
        cx.simulate_keystrokes("home");
        assert_eq!(selected(cx, &list), vec![item(0, 1)]);
        cx.simulate_keystrokes("down end");
        assert_eq!(selected(cx, &list), vec![item(2, 1)]);
    }

    #[gpui::test]
    fn page_keys_select_an_enabled_item_a_page_away(cx: &mut TestAppContext) {
        let mut disabled = vec![1, 18, 80];
        disabled.extend(35..=52);
        let delegate = SelectDelegate::new(&[2, 0, 78], false).disabled(&disabled);
        let (list, _, cx) = open_list(cx, delegate, false);
        cx.update(|window, cx| list.update(cx, |list, cx| list.focus(window, cx)));
        let mut press = |key: &str| {
            cx.simulate_keystrokes(key);
            let id = |ix: IndexPath| ix.row + if ix.section == 0 { 1 } else { 3 };
            selected(cx, &list).into_iter().map(id).collect::<Vec<_>>()
        };

        for id in [2, 17, 33, 34, 53, 69, 79, 79] {
            assert_eq!(press("pagedown"), [id]);
        }
        for id in [63, 53, 34, 19, 3, 2, 2] {
            assert_eq!(press("pageup"), [id]);
        }
    }

    #[gpui::test]
    fn a_page_key_selects_only_one_item(cx: &mut TestAppContext) {
        let (list, _, cx) = open_list(cx, SelectDelegate::new(&[40], false), true);
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));

        click(cx, item(0, 1), Modifiers::default(), 1);
        click(cx, item(0, 3), secondary, 1);
        cx.simulate_keystrokes("pagedown");
        assert_eq!(selected(cx, &list), vec![item(0, 19)]);
    }

    #[gpui::test]
    fn page_keys_work_from_the_search_box(cx: &mut TestAppContext) {
        let (list, _, cx) = open_list(cx, SelectDelegate::new(&[40], false), false);
        cx.update(|window, cx| {
            list.update(cx, |list, cx| {
                list.set_searchable(true, cx);
                list.focus(window, cx);
            })
        });

        cx.simulate_keystrokes("home down pagedown");
        assert_eq!(selected(cx, &list), vec![item(0, 15)]);
        cx.simulate_keystrokes("pageup");
        assert_eq!(selected(cx, &list), vec![item(0, 0)]);
    }

    #[gpui::test]
    fn a_search_highlights_the_first_enabled_match(cx: &mut TestAppContext) {
        // Ids 1 and 2 are in the first section, 3 to 6 in the last.
        let delegate = SelectDelegate::new(&[2, 4], false).disabled(&[2, 4]);
        let (list, events, cx) = open_list(cx, delegate, false);
        let mut search = |query: &str| {
            cx.update(|window, cx| {
                list.update(cx, |list, cx| list.set_query(query, window, cx));
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            list.read_with(cx, |list, _| list.selected_index())
        };

        // Of the matches 2, 4 and 6, the first two are disabled.
        assert_eq!(search("even"), Some(item(1, 1)));

        cx.update(|window, cx| list.update(cx, |list, cx| list.focus(window, cx)));
        cx.simulate_keystrokes("enter");
        assert_eq!(events.borrow().confirmed, vec![item(1, 1)]);
    }

    #[gpui::test]
    fn clicking_a_disabled_item_does_nothing(cx: &mut TestAppContext) {
        let delegate = SelectDelegate::new(&[3], false).disabled(&[2]);
        let (list, events, cx) = open_list(cx, delegate, true);
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));

        click(cx, item(0, 0), Modifiers::default(), 1);
        let before = events.borrow().selection_changes;
        for modifiers in [Modifiers::default(), secondary, Modifiers::shift()] {
            click(cx, item(0, 1), modifiers, 1);
            assert_eq!(selected(cx, &list), vec![item(0, 0)], "{modifiers:?}");
        }
        click(cx, item(0, 1), Modifiers::default(), 2);
        assert_eq!(selected(cx, &list), vec![item(0, 0)]);
        assert!(events.borrow().confirmed.is_empty(), "nor confirms it");
        assert_eq!(events.borrow().selection_changes, before);
        assert_eq!(
            list.read_with(cx, |list, _| list.selected_index()),
            Some(item(0, 0)),
            "the lead stays"
        );
    }
}
