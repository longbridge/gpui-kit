use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, DefiniteLength, Div, ElementId, Entity,
    FocusHandle, Focusable as _, Length, Pixels, StyleRefinement, Subscription, Window,
    prelude::FluentBuilder as _, px,
};

use gpui_base::{DeferredPopover, Placement, Positioner};

use crate::{
    ElementExt as _, IndexPath, Size,
    list::{ItemsHeight, ListState},
    popover::DROPDOWN_OFFSET,
    searchable_list::adapter::SearchableListAdapter,
    sizing::DROPDOWN_LIST_PADDING,
};

use super::delegate::{SearchableListDelegate, SearchableListItem};

/// Where a dropdown list was placed while it is open, and how tall its items
/// may be for it to stay on that side of its trigger.
#[derive(Clone, Default)]
pub(crate) struct MenuSide {
    side: Rc<Cell<Option<Placement>>>,
    /// Where the menu was placed, before its enter motion.
    placed: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The items' height when the menu at its own height fits on neither
    /// side of the trigger: the room on the side it was placed on.
    items_max_h: Rc<Cell<Option<Pixels>>>,
}

impl MenuSide {
    pub(crate) fn is_above(&self) -> bool {
        self.side.get() == Some(Placement::Top)
    }

    pub(crate) fn reset(&self) {
        self.side.set(None);
        self.placed.set(None);
        self.items_max_h.set(None);
    }

    /// Where the menu was placed, before its enter motion.
    #[cfg(test)]
    pub(crate) fn placed(&self) -> Option<Bounds<Pixels>> {
        self.placed.get()
    }

    /// `max_h`, or less where the menu would not fit beside its trigger.
    pub(crate) fn items_max_h(&self, max_h: Length) -> Length {
        self.items_max_h.get().map_or(max_h, Length::from)
    }

    /// After the menu was placed beside `trigger`: when it was pushed over the
    /// trigger for want of room on both sides, shortens its items by as much,
    /// so that from the next frame it fits on the side with more room.
    fn fit(&self, trigger: Bounds<Pixels>, items: &ItemsHeight, window: &Window) {
        let Some(placed) = self.placed.get() else {
            return;
        };
        let overlap = match self.side.get() {
            Some(Placement::Bottom) => trigger.bottom() + DROPDOWN_OFFSET - placed.top(),
            Some(Placement::Top) => placed.bottom() - (trigger.top() - DROPDOWN_OFFSET),
            _ => return,
        };
        let Some(height) = items.drawn.get() else {
            return;
        };
        if overlap < px(1.) || height <= px(0.) {
            return;
        }
        let max_h = (height - overlap).max(px(0.));
        self.items_max_h.set(Some(max_h));
        // The held height keeps a menu above its trigger as tall: hold it at
        // the new one.
        items.held.set(Some(max_h));
        window.on_next_frame(|window, _| window.refresh());
    }
}

pub(crate) fn menu_popup(
    menu_side: &MenuSide,
    id: impl Into<ElementId>,
    bounds: Bounds<Pixels>,
    items: ItemsHeight,
    surface: Div,
    cx: &App,
) -> Positioner {
    let side = menu_side.clone();
    let fit = menu_side.clone();
    let surface = surface.on_prepaint(move |_, window, _| fit.fit(bounds, &items, window));
    crate::popover::dropdown_popup(id, bounds, surface, cx)
        .when_some(side.side.get(), |popup, placement| {
            popup.placement(placement)
        })
        .on_position(move |position| {
            if side.side.get().is_none() {
                side.side.set(position.placement);
            }
            side.placed.set(Some(position.bounds));
        })
}

/// Shared infrastructure for all searchable-list-based components (`SelectState`, `ComboBoxState`).
///
/// This struct is a plain nested value inside a GPUI entity — it has no entity context of its
/// own and cannot call `cx.notify()` or `cx.emit()`. Callers are responsible for those after
/// calling mutable methods.
pub struct SearchableListState<D: SearchableListDelegate + 'static>
where
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    pub focus_handle: FocusHandle,
    /// Contains the focus while it is anywhere in the popup. Never focused itself.
    pub(crate) popup_focus_handle: FocusHandle,
    pub(crate) list: Entity<ListState<SearchableListAdapter<D>>>,
    pub(crate) selection: Vec<(IndexPath, D::Item)>,
    pub(crate) open: bool,
    /// Held while the popup is open, so that a component dropped without
    /// closing it first takes its registration with it.
    pub(crate) deferred_context: Option<DeferredPopover>,
    pub(crate) bounds: Bounds<Pixels>,

    // Shared options
    pub(crate) size: Size,
    pub(crate) style: StyleRefinement,
    pub(crate) cleanable: bool,
    pub(crate) placeholder: Option<gpui::SharedString>,
    pub(crate) search_placeholder: Option<gpui::SharedString>,
    pub(crate) highlight_matches: bool,
    pub(crate) variable_item_height: bool,
    pub(crate) menu_width: Length,
    pub(crate) menu_max_h: Length,
    pub(crate) menu_side: MenuSide,
    pub(crate) scroll_bounce: Option<bool>,
    pub(crate) disabled: bool,
    pub(crate) appearance: bool,
    pub(crate) empty: Option<Box<dyn Fn(&mut Window, &App) -> AnyElement + 'static>>,

    pub(crate) _subscriptions: Vec<Subscription>,
}

#[allow(private_bounds)]
impl<D: SearchableListDelegate + 'static> SearchableListState<D>
where
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    /// Create a new `SearchableListState`, creating the list entity in the given parent context.
    ///
    /// `on_confirm`, `on_cancel`, and `on_render_empty` are forwarded to the underlying adapter.
    /// `on_blur` is a function pointer invoked on the parent entity when focus leaves any of the
    /// list's focus handles.
    #[allow(clippy::too_many_arguments)]
    pub fn new<P: 'static>(
        delegate: D,
        selected_indices: Vec<IndexPath>,
        on_confirm: impl Fn(
            Option<IndexPath>,
            bool,
            &mut Window,
            &mut Context<ListState<SearchableListAdapter<D>>>,
        ) + 'static,
        on_cancel: impl Fn(
            Option<IndexPath>,
            &mut Window,
            &mut Context<ListState<SearchableListAdapter<D>>>,
        ) + 'static,
        on_render_empty: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
        on_blur: fn(&mut P, &mut Window, &mut Context<P>),
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> Self {
        let focus_handle = cx.focus_handle();

        let adapter = SearchableListAdapter::new(delegate, on_confirm, on_cancel, on_render_empty);
        let list = cx.new(|cx| ListState::new(adapter, window, cx).reset_on_cancel(false));

        let list_focus_handle = list.read(cx).focus_handle.clone();
        let list_search_focus_handle = list.read(cx).query_input.focus_handle(cx);

        let selection = {
            let delegate = &list.read(cx).delegate().delegate;

            selected_indices
                .iter()
                .copied()
                .filter_map(|ix| delegate.item(ix).map(|i| (ix, i.clone())))
                .collect::<Vec<_>>()
        };

        if let Some(cursor) = selected_indices.first().copied() {
            list.update(cx, |l, cx| {
                l.set_selected_index(Some(cursor), window, cx);
            });
        }

        // Prime the adapter's snapshot so the very first render pass sees correct check state.
        let initial_snapshot = selection.clone();
        list.update(cx, |l, _| {
            l.delegate_mut().update_selection_snapshot(initial_snapshot);
        });

        let _subscriptions = vec![
            cx.on_blur(&list_focus_handle, window, on_blur),
            cx.on_blur(&list_search_focus_handle, window, on_blur),
            cx.on_blur(&focus_handle, window, on_blur),
        ];

        Self {
            focus_handle,
            popup_focus_handle: cx.focus_handle(),
            list,
            selection,
            open: false,
            deferred_context: None,
            bounds: Bounds::default(),
            size: Size::default(),
            style: StyleRefinement::default(),
            cleanable: false,
            placeholder: None,
            search_placeholder: None,
            highlight_matches: false,
            variable_item_height: false,
            menu_width: Length::Auto,
            menu_max_h: gpui::rems(20.).into(),
            menu_side: MenuSide::default(),
            scroll_bounce: None,
            disabled: false,
            appearance: true,
            empty: None,
            _subscriptions,
        }
    }

    // MARK: Read-only accessors

    pub fn selection(&self) -> &[(IndexPath, D::Item)] {
        &self.selection
    }

    pub fn selected_values(&self) -> Vec<<D::Item as SearchableListItem>::Value> {
        self.selection
            .iter()
            .map(|(_ix, i)| i.value().clone())
            .collect()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Drop the search query, if there is one, so that a value lookup resolves
    /// against every item rather than the filtered view.
    ///
    /// A delegate's `position` answers for the list as it is currently
    /// displayed, which is what a click or a keyboard cursor needs. Projecting
    /// an authoritative value in from outside is not a position in that view:
    /// the value's item may be filtered out, and dropping it would let whatever
    /// the user last typed decide which values can be selected at all.
    ///
    /// Search runs synchronously for a delegate holding its own items, so a
    /// lookup right after this call sees the full set. One that fetches its
    /// items cannot answer for a value it has not fetched, and this cannot make
    /// it.
    pub(crate) fn clear_query(&mut self, window: &mut Window, cx: &mut App) {
        self.list.update(cx, |list, cx| {
            if !list.query_input.read(cx).value().is_empty() {
                list.set_query("", window, cx);
            }
        });
    }

    /// The width to measure each item at, or `None` to size every item like the
    /// first. A relative menu width is not known before layout, so items are
    /// measured at the trigger's width.
    pub(crate) fn variable_item_width(&self, window: &Window) -> Option<Pixels> {
        if !self.variable_item_height {
            return None;
        }
        let menu_width = match self.menu_width {
            Length::Definite(DefiniteLength::Absolute(width)) => width.to_pixels(window.rem_size()),
            _ => self.bounds.size.width,
        };
        Some((menu_width - DROPDOWN_LIST_PADDING * 2.).max(px(0.)))
    }

    // MARK: Mutation (no cx — callers emit events and notify)

    /// Add an index+item pair to the selection.
    ///
    /// Returns whether it was added: an item whose value is already selected is
    /// not added again, whichever row it occupies now.
    pub(crate) fn add_by_item(&mut self, index: IndexPath, item: D::Item) -> bool {
        if self
            .selection
            .iter()
            .any(|(_, selected)| selected.value() == item.value())
        {
            return false;
        }

        self.selection.push((index, item));

        true
    }

    /// Remove an index from the selection by index path.
    pub(crate) fn remove_by_index(&mut self, index: &IndexPath) -> bool {
        if let Some(pos) = self.selection.iter().position(|(ix, _)| ix == index) {
            self.selection.remove(pos);

            return true;
        }

        false
    }

    /// Add a single index to the selection by looking up the item in the list.
    ///
    /// Requires `cx` only to read the list entity; does not notify.
    pub fn add_selected_index(&mut self, index: IndexPath, cx: &App) -> bool {
        let Some(item) = self.list.read(cx).delegate().delegate.item(index).cloned() else {
            return false;
        };

        self.add_by_item(index, item)
    }

    /// Remove a single index from the selection.
    pub fn remove_selected_index(&mut self, index: IndexPath) -> bool {
        self.remove_by_index(&index)
    }

    /// Replace the entire selection, looking up items from the list.
    pub fn set_selected_indices(&mut self, indices: impl IntoIterator<Item = IndexPath>, cx: &App) {
        let indices: Vec<IndexPath> = indices.into_iter().collect();

        self.selection = indices
            .into_iter()
            .filter_map(|ix| {
                self.list
                    .read(cx)
                    .delegate()
                    .delegate
                    .item(ix)
                    .map(|i| (ix, i.clone()))
            })
            .collect();
    }

    /// Point the selection at the rows its values have now, after the query changed
    /// which rows there are. A value without a row keeps the index it had. Returns
    /// whether any moved.
    pub(crate) fn resolve_selected_indices<P: 'static>(&mut self, cx: &mut Context<P>) -> bool {
        let delegate = &self.list.read(cx).delegate().delegate;
        let mut moved = false;
        for (ix, item) in &mut self.selection {
            // Looking for a value goes through the rows, so first see if it is there.
            if delegate
                .item(*ix)
                .is_some_and(|row| row.value() == item.value())
            {
                continue;
            }
            if let Some(position) = delegate.position(item.value()) {
                moved |= std::mem::replace(ix, position) != position;
            }
        }
        if moved {
            self.sync_snapshot(cx);
        }
        moved
    }

    /// Push the current selection into the adapter's snapshot so the next render pass sees
    /// up-to-date check state. Call after every mutation that changes `self.selection`.
    pub(crate) fn sync_snapshot<P: 'static>(&self, cx: &mut Context<P>) {
        let snapshot = self.selection.clone();
        self.list.update(cx, |l, _| {
            l.delegate_mut().update_selection_snapshot(snapshot);
            l.invalidate_item_heights();
        });
    }

    /// Replace the delegate's items, keeping the cursor and the selection on
    /// the values they pointed at: an index is a position in the old items,
    /// not an identity. A selected value the new items no longer have is
    /// dropped, and the adapter's selection snapshot follows the selection.
    pub(crate) fn replace_items<P: 'static>(
        &mut self,
        items: D,
        window: &mut Window,
        cx: &mut Context<P>,
    ) {
        let mut selection = self.selection.clone();
        self.list.update(cx, |list, cx| {
            let cursor = list
                .selected_index()
                .and_then(|ix| list.delegate().delegate.item(ix))
                .and_then(|item| items.position(item.value()));
            selection.retain_mut(|(ix, item)| {
                let Some(position) = items.position(item.value()) else {
                    return false;
                };
                let Some(replacement) = items.item(position) else {
                    return false;
                };
                *ix = position;
                *item = replacement.clone();
                true
            });
            list.delegate_mut().delegate = items;
            list.set_selected_index(cursor, window, cx);
            list.delegate_mut()
                .update_selection_snapshot(selection.clone());
            list.invalidate_item_heights();
            cx.notify();
        });
        self.selection = selection;
    }
}
