use crate::TestSupportExt as _;
use gpui::StatefulInteractiveElement as _;
use std::{cell::RefCell, ops::Range, rc::Rc, time::Duration};

use gpui::{
    Action, AnyElement, App, AppContext as _, ClickEvent, Context, ElementId, Entity, EntityId,
    EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding,
    KeyDownEvent, Modifiers, MouseButton, ParentElement, Render, RenderOnce, SharedString,
    StyleRefinement, Styled, Task, UniformList, UniformListScrollHandle, View, ViewElement,
    WeakEntity, Window, div, prelude::FluentBuilder as _, uniform_list,
};

use crate::{
    LayoutDirection,
    actions::{
        Confirm, ExtendSelectionDown, ExtendSelectionUp, SelectDown, SelectLeft, SelectRight,
        SelectUp,
    },
    input::SelectAll,
    scroll_bounce::note_taken_scroll,
    selection::{SelectionEvents, SelectionKey, SelectionModel, SelectionSource},
    styled::StyledExt as _,
};

const CONTEXT: &str = "Tree";
/// Select the first or the last entry.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = tree, no_json)]
enum SelectEdge {
    First,
    Last,
}

/// How long the letters typed to find an entry are kept after the last one.
const TYPE_SELECT_TIMEOUT: Duration = Duration::from_secs(1);

#[doc(hidden)]
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(CONTEXT)),
        KeyBinding::new("home", SelectEdge::First, Some(CONTEXT)),
        KeyBinding::new("end", SelectEdge::Last, Some(CONTEXT)),
        KeyBinding::new("shift-up", ExtendSelectionUp, Some(CONTEXT)),
        KeyBinding::new("shift-down", ExtendSelectionDown, Some(CONTEXT)),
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

#[doc(hidden)]
pub const fn key_context() -> &'static str {
    CONTEXT
}

struct TreeItemState {
    expanded: bool,
    disabled: bool,
    folder: bool,
}

/// A tree item with a stable id, display label, children, and shared state.
#[derive(Clone)]
pub struct TreeItem {
    pub id: SharedString,
    pub label: SharedString,
    pub children: Vec<TreeItem>,
    state: Rc<RefCell<TreeItemState>>,
}

/// A flat representation of a tree item with its depth.
#[derive(Clone)]
pub struct TreeEntry {
    item: TreeItem,
    depth: usize,
}

impl TreeEntry {
    pub fn new(item: TreeItem, depth: usize) -> Self {
        Self { item, depth }
    }

    #[inline]
    pub fn item(&self) -> &TreeItem {
        &self.item
    }

    #[inline]
    pub fn depth(&self) -> usize {
        self.depth
    }

    #[inline]
    pub fn is_root(&self) -> bool {
        self.depth == 0
    }

    #[inline]
    pub fn is_folder(&self) -> bool {
        self.item.is_folder()
    }

    #[inline]
    pub fn is_expanded(&self) -> bool {
        self.item.is_expanded()
    }

    #[inline]
    pub fn is_disabled(&self) -> bool {
        self.item.is_disabled()
    }
}

/// Event emitted by a tree when user-visible expansion state changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeEvent {
    Expanded(SharedString),
    Collapsed(SharedString),
}

impl TreeItem {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            children: Vec::new(),
            state: Rc::new(RefCell::new(TreeItemState {
                expanded: false,
                disabled: false,
                folder: false,
            })),
        }
    }

    pub fn child(mut self, child: TreeItem) -> Self {
        self.children.push(child);
        self
    }

    pub fn children(mut self, children: impl IntoIterator<Item = TreeItem>) -> Self {
        self.children.extend(children);
        self
    }

    pub fn expanded(self, expanded: bool) -> Self {
        self.state.borrow_mut().expanded = expanded;
        self
    }

    pub fn disabled(self, disabled: bool) -> Self {
        self.state.borrow_mut().disabled = disabled;
        self
    }

    /// Marks this item as a folder even when it has no children yet, such as
    /// an empty directory or a branch whose children are loaded on expand.
    ///
    /// Passing `false` clears the explicit flag; an item with children is
    /// still treated as a folder.
    pub fn folder(self, folder: bool) -> Self {
        self.state.borrow_mut().folder = folder;
        self
    }

    #[inline]
    pub fn is_folder(&self) -> bool {
        self.state.borrow().folder || !self.children.is_empty()
    }

    pub fn is_disabled(&self) -> bool {
        self.state.borrow().disabled
    }

    #[inline]
    pub fn is_expanded(&self) -> bool {
        self.state.borrow().expanded
    }

    /// Returns the target's ancestors from nearest parent to root.
    pub fn ancestors(&self, target_id: &SharedString) -> Option<Vec<TreeItem>> {
        self.ancestor_refs(target_id)
            .map(|path| path.into_iter().cloned().collect())
    }

    /// Like [`Self::ancestors`], but borrows the ancestors instead of
    /// deep-cloning each one's subtree.
    fn ancestor_refs(&self, target_id: &SharedString) -> Option<Vec<&TreeItem>> {
        if self.id == *target_id {
            return Some(Vec::new());
        }

        for child in &self.children {
            if let Some(mut path) = child.ancestor_refs(target_id) {
                path.push(self);
                return Some(path);
            }
        }

        None
    }
}

/// The interaction state supplied while rendering a visible tree entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreeEntryState {
    selected: bool,
    previous_selected: bool,
    next_selected: bool,
    right_clicked: bool,
}

impl TreeEntryState {
    #[inline]
    pub fn is_selected(self) -> bool {
        self.selected
    }

    /// Whether the entry drawn right before this one is selected too; only
    /// set on a selected entry of a [`TreeState::multiple`] tree.
    #[inline]
    pub fn is_previous_selected(self) -> bool {
        self.previous_selected
    }

    /// Whether the entry drawn right after this one is selected too; only
    /// set on a selected entry of a [`TreeState::multiple`] tree.
    #[inline]
    pub fn is_next_selected(self) -> bool {
        self.next_selected
    }

    #[inline]
    pub fn is_right_clicked(self) -> bool {
        self.right_clicked
    }
}

type RenderItem = dyn Fn(usize, &TreeEntry, TreeEntryState, &mut Window, &mut App) -> AnyElement;

/// The visible entries as rows of a [`SelectionModel`], keyed by item id.
struct TreeRows<'a>(&'a [TreeEntry]);

impl SelectionSource for TreeRows<'_> {
    fn row_count(&self) -> usize {
        self.0.len()
    }

    fn row_key(&self, row: usize) -> Option<SelectionKey> {
        self.0
            .get(row)
            .map(|entry| SelectionKey::from(entry.item.id.clone()))
    }
}

/// Behavior and interaction state for a virtualized tree.
pub struct TreeState {
    focus_handle: FocusHandle,
    entries: Vec<TreeEntry>,
    scroll_handle: UniformListScrollHandle,
    /// The selected entry, or with [`Self::multiple`] the lead entry the
    /// keyboard moves from, selected or not.
    selected_ix: Option<usize>,
    /// Used only with [`Self::multiple`].
    selection: SelectionModel,
    selection_events: Entity<SelectionEvents>,
    right_clicked_ix: Option<usize>,
    /// The lowercase letters typed to find an entry by its label.
    typed_prefix: String,
    /// Clears `typed_prefix` after a pause.
    _type_select_timeout: Option<Task<()>>,
    list_style: StyleRefinement,
}

impl EventEmitter<TreeEvent> for TreeState {}

impl Focusable for TreeState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TreeState {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            entries: Vec::new(),
            scroll_handle: UniformListScrollHandle::default(),
            selected_ix: None,
            selection: SelectionModel::new().keyed(true),
            selection_events: cx.new(|_| SelectionEvents::new()),
            right_clicked_ix: None,
            typed_prefix: String::new(),
            _type_select_timeout: None,
            list_style: StyleRefinement::default(),
        }
    }

    /// Allows more than one selected entry, default is `false`.
    ///
    /// A secondary-click (⌘ on macOS, Ctrl elsewhere) adds or removes an
    /// entry without expanding it, Shift-click and Shift+Up/Down select a
    /// range, and ⌘A / Ctrl+A selects every entry, including those in
    /// collapsed folders and those added later. Entries keep their selection
    /// by item id while folders expand and collapse.
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.selection.set_multiple(multiple);
        self
    }

    /// Returns the entity that emits [`SelectionChange`] when the multiple
    /// selection changes; read it with [`Self::selected_indices`].
    ///
    /// [`SelectionChange`]: crate::SelectionChange
    pub fn selection_events(&self) -> &Entity<SelectionEvents> {
        &self.selection_events
    }

    pub(crate) fn is_multiple(&self) -> bool {
        self.selection.is_multiple()
    }

    /// The selected entries in display order.
    ///
    /// Entries hidden in a collapsed folder are left out but stay selected,
    /// and show it again when the folder expands. A disabled entry is never
    /// selected. Scans the visible entries with [`Self::multiple`].
    pub fn selected_indices(&self) -> Vec<usize> {
        if self.is_multiple() {
            let mut rows = self.selection.selected_rows(&TreeRows(&self.entries));
            rows.retain(|&ix| !self.entries[ix].is_disabled());
            rows
        } else {
            self.selected_ix.into_iter().collect()
        }
    }

    /// Replaces the selection with the entries at `indices`; the first
    /// becomes the anchor of the next Shift range and the last the lead.
    ///
    /// With [`Self::multiple`] disabled entries are skipped; without it only
    /// the last entry is selected.
    pub fn set_selected_indices(
        &mut self,
        indices: impl IntoIterator<Item = usize>,
        cx: &mut Context<Self>,
    ) {
        let len = self.entries.len();
        let indices = indices.into_iter().filter(|ix| *ix < len);
        if !self.is_multiple() {
            let ix = indices.last();
            if ix != self.selected_ix {
                self.set_selected_index(ix, cx);
            }
            return;
        }
        let entries = &self.entries;
        let indices =
            indices.filter(|ix| entries.get(*ix).is_some_and(|entry| !entry.is_disabled()));
        let changed = self.selection.select_rows(indices, &TreeRows(entries));
        self.sync_lead();
        self.selection_changed(changed, cx);
    }

    pub fn items(mut self, items: impl Into<Vec<TreeItem>>) -> Self {
        self.replace_items(items.into());
        self
    }

    pub fn set_items(&mut self, items: impl Into<Vec<TreeItem>>, cx: &mut Context<Self>) {
        let multiple = self.is_multiple();
        let selection_changed = multiple
            && (!self.selection.is_empty(&TreeRows(&self.entries))
                || self.selection.lead().is_some());
        self.replace_items(items.into());
        self.selected_ix = None;
        self.right_clicked_ix = None;
        if multiple {
            self.selection = SelectionModel::new().keyed(true).multiple(true);
        }
        if selection_changed {
            self.selection_events
                .update(cx, SelectionEvents::emit_change);
        }
        cx.notify();
    }

    /// The selected entry. With [`Self::multiple`], the lead entry while it
    /// is selected.
    pub fn selected_index(&self) -> Option<usize> {
        if self.is_multiple() && !self.is_lead_selected() {
            return None;
        }
        self.selected_ix
    }

    /// Selects only the entry at `ix`, or clears the selection with `None`.
    pub fn set_selected_index(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        if self.is_multiple() {
            self.select_only(ix, cx);
            return;
        }
        self.selected_ix = ix;
        cx.notify();
    }

    pub fn set_selected_item(&mut self, item: Option<&TreeItem>, cx: &mut Context<Self>) {
        let ix = if let Some(item) = item {
            let mut ix = self.index_of(&item.id);
            if ix.is_none() {
                self.expand_ancestors(item.id.clone(), cx);
                ix = self.index_of(&item.id);
            }
            ix
        } else {
            None
        };
        if self.is_multiple() {
            self.select_only(ix, cx);
            return;
        }
        self.selected_ix = ix;
        cx.notify();
    }

    pub fn selected_item(&self) -> Option<&TreeItem> {
        self.selected_index()
            .and_then(|ix| self.entries.get(ix).map(TreeEntry::item))
    }

    pub fn selected_entry(&self) -> Option<&TreeEntry> {
        self.selected_index().and_then(|ix| self.entries.get(ix))
    }

    fn is_lead_selected(&self) -> bool {
        self.selected_ix
            .and_then(|ix| self.entries.get(ix))
            .is_some_and(|entry| !entry.is_disabled())
            && self
                .selection
                .lead()
                .is_some_and(|lead| self.selection.contains(lead))
    }

    /// Whether the entry at `ix` is drawn selected. With [`Self::multiple`]
    /// a disabled entry never is, though a Select All or Shift range spans
    /// it, as an `NSTableView` row that cannot be selected.
    fn is_entry_selected(&self, ix: usize) -> bool {
        if self.is_multiple() {
            self.entries
                .get(ix)
                .is_some_and(|entry| !entry.is_disabled())
                && self
                    .selection
                    .is_row_selected(ix, || TreeRows(&self.entries).row_key(ix))
        } else {
            self.selected_ix == Some(ix)
        }
    }

    /// Selects only `ix` in a multiple selection, or clears it with `None`.
    fn select_only(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        let changed = match ix.filter(|ix| *ix < self.entries.len()) {
            Some(ix) => self.selection.select_only(ix, &TreeRows(&self.entries)),
            None => self.selection.clear(&TreeRows(&self.entries)),
        };
        if ix.is_some() {
            self.selected_ix = ix;
        }
        self.selection_changed(changed, cx);
    }

    /// Takes the lead entry from the selection model.
    fn sync_lead(&mut self) {
        self.selected_ix = self.selection.lead_row(&TreeRows(&self.entries));
    }

    fn selection_changed(&mut self, changed: bool, cx: &mut Context<Self>) {
        if changed {
            self.selection_events
                .update(cx, SelectionEvents::emit_change);
            cx.notify();
        }
    }

    pub fn entry(&self, ix: usize) -> Option<&TreeEntry> {
        self.entries.get(ix)
    }

    pub fn scroll_handle(&self) -> &UniformListScrollHandle {
        &self.scroll_handle
    }

    pub fn scroll_to_item(&mut self, ix: usize, strategy: gpui::ScrollStrategy) {
        self.scroll_handle.scroll_to_item(ix, strategy);
    }

    pub fn index_of(&self, id: &SharedString) -> Option<usize> {
        self.entries.iter().position(|entry| &entry.item.id == id)
    }

    pub fn reveal_item(
        &mut self,
        id: &SharedString,
        strategy: gpui::ScrollStrategy,
        cx: &mut Context<Self>,
    ) {
        self.expand_ancestors(id.clone(), cx);
        if let Some(ix) = self.index_of(id) {
            self.scroll_to_item(ix, strategy);
            cx.notify();
        }
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    fn replace_items(&mut self, items: Vec<TreeItem>) {
        self.entries.clear();
        for item in items {
            self.push_root(item);
        }
    }

    fn expand_ancestors(&mut self, target_id: SharedString, cx: &mut Context<Self>) {
        // Entries are in depth-first order, so the root containing the target
        // precedes every descendant entry whose subtree could also contain it.
        let ancestors = self
            .entries
            .iter()
            .filter(|entry| entry.is_root())
            .find_map(|entry| entry.item.ancestor_refs(&target_id))
            .unwrap_or_default();

        if ancestors.is_empty() {
            return;
        }

        for ancestor in ancestors.into_iter().rev() {
            if !ancestor.is_expanded() {
                ancestor.state.borrow_mut().expanded = true;
                cx.emit(TreeEvent::Expanded(ancestor.id.clone()));
            }
        }
        self.rebuild_entries();
    }

    /// Moves an owned root item into the entries, flattening its visible
    /// descendants by reference so the root's subtree is not cloned.
    fn push_root(&mut self, mut item: TreeItem) {
        let children = if item.is_expanded() {
            std::mem::take(&mut item.children)
        } else {
            Vec::new()
        };

        let ix = self.entries.len();
        self.entries.push(TreeEntry::new(item, 0));
        if !children.is_empty() {
            for child in &children {
                self.add_entry(child, 1);
            }
            self.entries[ix].item.children = children;
        }
    }

    fn add_entry(&mut self, item: &TreeItem, depth: usize) {
        self.entries.push(TreeEntry::new(item.clone(), depth));
        if item.is_expanded() {
            for child in &item.children {
                self.add_entry(child, depth + 1);
            }
        }
    }

    fn toggle_expand(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get(ix) else {
            return;
        };
        // A disabled entry is inert: the pointer path skips it when rendering,
        // and the keyboard path lands here, so the guard belongs here too.
        if !entry.is_folder() || entry.is_disabled() {
            return;
        }

        let expanded = !entry.is_expanded();
        let id = entry.item.id.clone();
        entry.item.state.borrow_mut().expanded = expanded;
        cx.emit(if expanded {
            TreeEvent::Expanded(id)
        } else {
            TreeEvent::Collapsed(id)
        });
        self.right_clicked_ix = None;
        self.rebuild_entries();
    }

    fn rebuild_entries(&mut self) {
        // Rebuilding can insert or remove entries before the selected and
        // right-clicked ones, so keep those by id instead of by index.
        let selected_id = self
            .selected_ix
            .and_then(|ix| self.entries.get(ix))
            .map(|entry| entry.item.id.clone());
        let right_clicked_id = self
            .right_clicked_ix
            .and_then(|ix| self.entries.get(ix))
            .map(|entry| entry.item.id.clone());

        let roots = std::mem::take(&mut self.entries)
            .into_iter()
            .filter(TreeEntry::is_root)
            .map(|entry| entry.item)
            .collect::<Vec<_>>();
        self.replace_items(roots);

        self.selected_ix = selected_id.and_then(|id| self.index_of(&id));
        self.right_clicked_ix = right_clicked_id.and_then(|id| self.index_of(&id));
        if self.is_multiple() {
            self.selection.invalidate_rows(self.entries.len());
        }
    }

    fn on_action_confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        if self
            .selected_ix
            .and_then(|ix| self.entries.get(ix).map(|entry| (ix, entry.is_folder())))
            .is_some_and(|(ix, is_folder)| {
                if is_folder {
                    self.toggle_expand(ix, cx);
                }
                is_folder
            })
        {
            cx.notify();
        }
    }

    // The arrow toward the end edge expands and the one toward the start
    // collapses: Right and Left in LTR, Left and Right in RTL.
    fn on_action_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let expand = LayoutDirection::global(cx).is_rtl();
        self.set_selected_expanded(expand, window, cx);
    }

    fn on_action_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let expand = !LayoutDirection::global(cx).is_rtl();
        self.set_selected_expanded(expand, window, cx);
    }

    /// Expands (or collapses) the selected folder. Collapsing a leaf, or a
    /// folder that is already closed, moves the selection to its parent
    /// instead, as a tree view does.
    fn set_selected_expanded(
        &mut self,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((ix, entry)) = self
            .selected_ix
            .and_then(|ix| Some((ix, self.entries.get(ix)?)))
        else {
            return;
        };
        if entry.is_folder() && entry.is_expanded() != expanded {
            self.toggle_expand(ix, cx);
            cx.notify();
            return;
        }
        if expanded {
            return;
        }

        // The closest ancestor that can be selected, as the sidebar menu
        // does: the entries above at a smaller depth, nearest first.
        let mut ancestor_depth = entry.depth();
        let parent = (0..ix).rev().find(|ix| {
            let entry = &self.entries[*ix];
            if entry.depth() >= ancestor_depth {
                return false;
            }
            ancestor_depth = entry.depth();
            !entry.is_disabled()
        });
        if let Some(parent) = parent {
            self.select_entry(parent, false, window, cx);
        }
    }

    fn on_action_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.select_adjacent_entry(false, window, cx);
    }

    fn on_action_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.select_adjacent_entry(true, window, cx);
    }

    fn on_action_select_edge(
        &mut self,
        edge: &SelectEdge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut entries = self.entries.iter();
        let ix = match edge {
            SelectEdge::First => entries.position(|entry| !entry.is_disabled()),
            SelectEdge::Last => entries.rposition(|entry| !entry.is_disabled()),
        };
        if let Some(ix) = ix {
            self.select_entry(ix, *edge == SelectEdge::Last, window, cx);
        }
    }

    /// Select the next enabled entry whose label starts with the letters
    /// typed since the last pause.
    /// One letter, or the same letter again, moves on from the selected
    /// entry; a longer prefix keeps the selection while its entry matches.
    fn select_by_typing(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keys typed in a control inside an entry, such as a rename input,
        // bubble up here too and belong to that control.
        if !self.focus_handle.is_focused(window) {
            return;
        }

        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return;
        }

        let Some(text) = event.keystroke.key_char.as_deref() else {
            return;
        };

        // A space after letters is part of the label, i.e. "New York".
        if text.chars().any(char::is_control)
            || (self.typed_prefix.is_empty() && text.trim().is_empty())
        {
            return;
        }

        self.typed_prefix.push_str(&text.to_lowercase());
        self._type_select_timeout = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPE_SELECT_TIMEOUT).await;
            _ = this.update(cx, |this, _| this.typed_prefix.clear());
        }));

        let mut letters = self.typed_prefix.chars();
        let first = letters.next();
        let (prefix, after_selected) = if letters.all(|c| Some(c) == first) {
            (first.map(String::from).unwrap_or_default(), true)
        } else {
            (self.typed_prefix.clone(), false)
        };

        let len = self.entries.len();
        let selected = self.selected_ix.filter(|ix| *ix < len);
        let start = selected.map_or(0, |ix| ix + usize::from(after_selected));
        let found = (start..len).chain(0..start).find(|&ix| {
            let entry = &self.entries[ix];
            // Compared by character, because a tree can have many entries.
            let label = entry.item.label.trim_start().chars();
            let mut label = label.flat_map(char::to_lowercase);
            !entry.is_disabled() && prefix.chars().all(|c| label.next() == Some(c))
        });

        if let Some(ix) = found {
            let forward = selected.is_none_or(|selected| ix >= selected);
            self.select_entry(ix, forward, window, cx);
            cx.stop_propagation();
        }
    }

    fn on_action_extend_up(
        &mut self,
        _: &ExtendSelectionUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_to_adjacent_entry(false, window, cx);
    }

    fn on_action_extend_down(
        &mut self,
        _: &ExtendSelectionDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_to_adjacent_entry(true, window, cx);
    }

    fn on_action_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        // The model counts disabled entries, which are never selected, so ask
        // whether an enabled one was not.
        let adds_entry = (0..self.entries.len())
            .any(|ix| !self.entries[ix].is_disabled() && !self.is_entry_selected(ix));
        let changed = self.selection.select_all(&TreeRows(&self.entries)) && adds_entry;
        self.selection_changed(changed, cx);
    }

    /// Moves the lead to the next enabled entry and selects the range from
    /// the anchor to it. Stops at the ends instead of wrapping, so a range
    /// never jumps across the whole tree.
    fn extend_to_adjacent_entry(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.entries.len();
        let Some(lead) = self.selected_ix.filter(|ix| *ix < len) else {
            self.select_adjacent_entry(forward, window, cx);
            return;
        };
        let next = if forward {
            (lead + 1..len).find(|ix| !self.entries[*ix].is_disabled())
        } else {
            (0..lead).rev().find(|ix| !self.entries[*ix].is_disabled())
        };
        let Some(ix) = next else {
            return;
        };
        let changed = self
            .selection
            .extend_to(ix, false, &TreeRows(&self.entries));
        self.selected_ix = Some(ix);
        note_taken_scroll(&self.scroll_handle, window, cx);
        self.scroll_handle.scroll_to_item(
            ix,
            if forward {
                gpui::ScrollStrategy::Bottom
            } else {
                gpui::ScrollStrategy::Top
            },
        );
        self.selection_changed(changed, cx);
    }

    /// Select the next enabled entry in the asked direction, wrapping at the
    /// ends.
    ///
    /// A disabled entry is skipped, as the pointer path and the other roving
    /// widgets (`Tabs`, `RadioGroup`, the menu) already skip theirs: the
    /// selection must not rest on an entry nothing can activate. When every
    /// entry is disabled the selection stays where it is.
    fn select_adjacent_entry(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.entries.len();
        if len == 0 {
            return;
        }
        let step = if forward { 1 } else { len - 1 };
        let mut ix = match self.selected_ix {
            Some(ix) if ix < len => (ix + step) % len,
            // Nothing is selected, or the selection is past a rebuilt list:
            // start from the matching end.
            _ if forward => 0,
            _ => len - 1,
        };
        for _ in 0..len {
            if !self.entries[ix].is_disabled() {
                self.select_entry(ix, forward, window, cx);
                return;
            }
            ix = (ix + step) % len;
        }
    }

    /// Selects only the entry at `ix` from the keyboard and scrolls it into
    /// view at the edge it was reached from.
    fn select_entry(
        &mut self,
        ix: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_multiple() {
            let changed = self.selection.select_only(ix, &TreeRows(&self.entries));
            if changed {
                self.selection_events
                    .update(cx, SelectionEvents::emit_change);
            }
        }
        self.selected_ix = Some(ix);
        note_taken_scroll(&self.scroll_handle, window, cx);
        self.scroll_handle.scroll_to_item(
            ix,
            if forward {
                gpui::ScrollStrategy::Bottom
            } else {
                gpui::ScrollStrategy::Top
            },
        );
        cx.notify();
    }

    fn on_entry_click(&mut self, ix: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        // The click closes the row menu, so its outline goes with it.
        self.right_clicked_ix = None;
        if self.is_multiple() {
            let rows = TreeRows(&self.entries);
            let secondary = modifiers.secondary(cx);
            let changed = if modifiers.shift {
                self.selection.extend_to(ix, secondary, &rows)
            } else if secondary {
                self.selection.toggle(ix, &rows)
            } else {
                self.selection.select_only(ix, &rows)
            };
            self.selected_ix = Some(ix);
            if changed {
                self.selection_events
                    .update(cx, SelectionEvents::emit_change);
            }
            // A modified click edits the selection; only a plain click opens
            // or closes a folder.
            if modifiers.shift || secondary {
                cx.notify();
                return;
            }
        } else {
            self.selected_ix = Some(ix);
        }
        self.toggle_expand(ix, cx);
        cx.notify();
    }

    fn render_entries(&self, render_item: Rc<RenderItem>, cx: &mut Context<Self>) -> UniformList {
        // The listeners of all entries share one weak handle.
        let this = Rc::new(cx.weak_entity());
        uniform_list("entries", self.entries.len(), {
            cx.processor(move |state, visible_range: Range<usize>, window, cx| {
                visible_range
                    .map(|ix| {
                        let entry = &state.entries[ix];
                        let selected = state.is_entry_selected(ix);
                        let joined = selected && state.is_multiple();
                        let entry_state = TreeEntryState {
                            selected,
                            previous_selected: joined && ix > 0 && state.is_entry_selected(ix - 1),
                            next_selected: joined
                                && ix + 1 < state.entries.len()
                                && state.is_entry_selected(ix + 1),
                            right_clicked: Some(ix) == state.right_clicked_ix,
                        };
                        div()
                            .id(ix)
                            .test_support()
                            .role(gpui::Role::TreeItem)
                            .aria_label(entry.item().label.clone())
                            .aria_selected(entry_state.selected)
                            .when(entry.is_folder(), |this| {
                                this.aria_expanded(entry.is_expanded())
                            })
                            .child((render_item)(ix, entry, entry_state, window, cx))
                            .when(!entry.is_disabled(), |row| {
                                // Select and toggle on a full click, like `List` and `Table`
                                // rows, so a press that is dragged away leaves the entry alone.
                                row.on_click({
                                    let this = this.clone();
                                    move |event: &ClickEvent, _, cx| {
                                        this.update(cx, |state, cx| {
                                            state.on_entry_click(ix, event.modifiers(), cx);
                                        })
                                        .ok();
                                    }
                                })
                                .on_mouse_down(
                                    MouseButton::Right,
                                    {
                                        let this = this.clone();
                                        move |_, _, cx| {
                                            this.update(cx, |state, cx| {
                                                state.right_clicked_ix = Some(ix);
                                                cx.notify();
                                            })
                                            .ok();
                                        }
                                    },
                                )
                            })
                    })
                    .collect()
            })
        })
        .track_scroll(&self.scroll_handle)
        .refine_style(&self.list_style)
    }
}

impl Render for TreeState {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_entries(Rc::new(|_, _, _, _, _| div().into_any_element()), cx)
    }
}

/// The entries of a [`Tree`], a view of its state. It holds the closure from
/// [`Tree::item`] so that the state does not: the closure often captures the
/// view that owns the state.
struct TreeEntries {
    state: Entity<TreeState>,
    render_item: Rc<RenderItem>,
}

impl View for TreeEntries {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.state.entity_id())
    }

    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.state.update(cx, |state, cx| {
            state
                .render_entries(self.render_item, cx)
                .into_any_element()
        })
    }
}

/// An unstyled, virtualized tree element.
///
/// A click on an entry, a press and release on that same entry, selects it
/// and expands or collapses it when it is a folder. Click handlers in the
/// content from [`Tree::item`] run first, so they still see the previous
/// selection. To drag entries, use `on_drag` on that content: a press that
/// starts a drag is not a click.
#[derive(IntoElement)]
pub struct Tree {
    id: ElementId,
    state: Entity<TreeState>,
    style: StyleRefinement,
    list_style: StyleRefinement,
    render_item: Option<Rc<RenderItem>>,
}

impl Tree {
    pub fn new(state: &Entity<TreeState>) -> Self {
        Self {
            id: ("tree", state.entity_id()).into(),
            state: state.clone(),
            style: StyleRefinement::default(),
            list_style: StyleRefinement::default(),
            render_item: None,
        }
    }

    /// Supplies the application-owned content for each visible entry.
    pub fn item<R>(mut self, render_item: R) -> Self
    where
        R: Fn(usize, &TreeEntry, TreeEntryState, &mut Window, &mut App) -> AnyElement + 'static,
    {
        self.render_item = Some(Rc::new(render_item));
        self
    }

    /// Applies caller-owned presentation to the internal virtual list.
    pub fn list_style(mut self, style: StyleRefinement) -> Self {
        self.list_style = style;
        self
    }
}

impl Styled for Tree {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// A listener on the tree state. All of them share one weak handle.
fn listener<A: 'static>(
    state: &Rc<WeakEntity<TreeState>>,
    handler: fn(&mut TreeState, &A, &mut Window, &mut Context<TreeState>),
) -> impl Fn(&A, &mut Window, &mut App) + 'static {
    let state = state.clone();
    move |action, window, cx| {
        state
            .update(cx, |state, cx| handler(state, action, window, cx))
            .ok();
    }
}

impl RenderOnce for Tree {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let render_item = self
            .render_item
            .unwrap_or_else(|| Rc::new(|_, _, _, _, _| div().into_any_element()));
        let (root, right_clicked, multiple, typing) = self.state.update(cx, |state, _| {
            state.list_style = self.list_style;
            (
                div().track_focus(&state.focus_handle),
                state.right_clicked_ix.is_some(),
                state.is_multiple(),
                // Letters are for the tree itself, and moving the focus redraws it.
                state.focus_handle.is_focused(window) && !state.entries.is_empty(),
            )
        });
        let state = Rc::new(self.state.downgrade());

        root.id(self.id)
            .when(right_clicked, |this| {
                let state = self.state.clone();
                this.on_mouse_down_out(move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        state.right_clicked_ix = None;
                        cx.notify();
                    });
                })
            })
            .test_support()
            .role(gpui::Role::Tree)
            .key_context(CONTEXT)
            .when(typing, |this| {
                this.on_key_down(listener(&state, TreeState::select_by_typing))
            })
            .on_action(listener(&state, TreeState::on_action_confirm))
            .on_action(listener(&state, TreeState::on_action_left))
            .on_action(listener(&state, TreeState::on_action_right))
            .on_action(listener(&state, TreeState::on_action_up))
            .on_action(listener(&state, TreeState::on_action_down))
            .on_action(listener(&state, TreeState::on_action_select_edge))
            .when(multiple, |this| {
                this.on_action(listener(&state, TreeState::on_action_extend_up))
                    .on_action(listener(&state, TreeState::on_action_extend_down))
                    .on_action(listener(&state, TreeState::on_action_select_all))
            })
            .child(ViewElement::new(TreeEntries {
                state: self.state,
                render_item,
            }))
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SelectionChange;
    use gpui::{
        Modifiers, MouseUpEvent, Pixels, Point, Subscription, TestAppContext, VisualTestContext,
        point, px,
    };

    struct EventCollector {
        events: Rc<RefCell<Vec<TreeEvent>>>,
        _subscription: Subscription,
    }

    impl EventCollector {
        fn new(state: &Entity<TreeState>, cx: &mut Context<Self>) -> Self {
            let events = Rc::new(RefCell::new(Vec::new()));
            let captured = events.clone();
            let subscription = cx.subscribe(state, move |_, _, event, _| {
                captured.borrow_mut().push(event.clone());
            });
            Self {
                events,
                _subscription: subscription,
            }
        }
    }

    impl Render for EventCollector {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[test]
    fn clones_share_state_and_ancestors_keep_nearest_first_order() {
        let leaf = TreeItem::new("leaf", "Leaf");
        let branch = TreeItem::new("branch", "Branch").child(leaf.clone());
        let root = TreeItem::new("root", "Root").child(branch);

        leaf.clone().disabled(true).expanded(true);
        assert!(leaf.is_disabled());
        assert!(leaf.is_expanded());

        let ancestors = root.ancestors(&"leaf".into()).unwrap();
        assert_eq!(
            ancestors
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["branch", "root"]
        );
    }

    #[gpui::test]
    fn state_flattens_expanded_items_and_resets_selection(cx: &mut gpui::TestAppContext) {
        let items = vec![
            TreeItem::new("src", "src")
                .expanded(true)
                .child(TreeItem::new("src/lib.rs", "lib.rs")),
            TreeItem::new("README.md", "README.md"),
        ];
        let state = cx.new(|cx| TreeState::new(cx).items(items));

        state.update(cx, |state, cx| {
            assert_eq!(state.entries.len(), 3);
            assert_eq!(state.entries[1].depth(), 1);
            state.set_selected_index(Some(1), cx);
            state.set_items(vec![TreeItem::new("Cargo.toml", "Cargo.toml")], cx);
            assert_eq!(state.selected_index(), None);
            assert_eq!(state.entries.len(), 1);
        });
    }

    #[gpui::test]
    fn selecting_hidden_item_expands_its_ancestors(cx: &mut gpui::TestAppContext) {
        let target = TreeItem::new("src/ui/tree.rs", "tree.rs");
        let root =
            TreeItem::new("src", "src").child(TreeItem::new("src/ui", "ui").child(target.clone()));
        let state = cx.new(|cx| TreeState::new(cx).items(vec![root]));

        state.update(cx, |state, cx| {
            state.set_selected_item(Some(&target), cx);
            assert_eq!(state.entries.len(), 3);
            assert_eq!(
                state.selected_item().map(|item| item.id.as_str()),
                Some("src/ui/tree.rs")
            );
        });
    }

    /// A tree that nothing else draws again must show the item it was asked to
    /// reveal, whether its folder opens for it or it is only scrolled to.
    #[gpui::test]
    fn revealing_an_item_draws_the_tree_again(cx: &mut gpui::TestAppContext) {
        let docs = TreeItem::new("docs", "docs").child(TreeItem::new("docs/a", "a"));
        let state = cx.new(|cx| TreeState::new(cx).items(vec![docs]));
        let draws = Rc::new(std::cell::Cell::new(0));
        let observed = draws.clone();
        let _subscription =
            cx.update(|cx| cx.observe(&state, move |_, _| observed.set(observed.get() + 1)));

        for expected in 1..=2 {
            state.update(cx, |state, cx| {
                state.reveal_item(&"docs/a".into(), gpui::ScrollStrategy::Top, cx);
            });
            assert_eq!(draws.get(), expected);
        }
    }

    #[gpui::test]
    fn revealing_item_under_later_root_keeps_other_subtrees(cx: &mut gpui::TestAppContext) {
        let guide = TreeItem::new("docs/guide", "guide").child(TreeItem::new("docs/guide/a", "a"));
        let docs = TreeItem::new("docs", "docs").expanded(true).child(guide);
        let ui = TreeItem::new("src/ui", "ui").child(TreeItem::new("src/ui/tree.rs", "tree.rs"));
        let src = TreeItem::new("src", "src").child(ui);
        let state = cx.new(|cx| TreeState::new(cx).items(vec![docs, src]));

        state.update(cx, |state, cx| {
            assert_eq!(state.entries.len(), 3);
            state.reveal_item(&"src/ui/tree.rs".into(), gpui::ScrollStrategy::Top, cx);
            assert_eq!(
                state
                    .entries
                    .iter()
                    .map(|entry| (entry.item().id.as_str(), entry.depth()))
                    .collect::<Vec<_>>(),
                vec![
                    ("docs", 0),
                    ("docs/guide", 1),
                    ("src", 0),
                    ("src/ui", 1),
                    ("src/ui/tree.rs", 2),
                ]
            );
            assert!(state.entries[0].is_folder());
            assert_eq!(state.entries[0].item().children.len(), 1);

            state.toggle_expand(1, cx);
            assert_eq!(state.index_of(&"docs/guide/a".into()), Some(2));
        });
    }

    #[gpui::test]
    fn revealing_an_item_keeps_the_selected_entry(cx: &mut gpui::TestAppContext) {
        let docs = TreeItem::new("docs", "docs")
            .child(TreeItem::new("docs/guide", "guide").child(TreeItem::new("docs/guide/a", "a")));
        let src = TreeItem::new("src", "src");
        let state = cx.new(|cx| TreeState::new(cx).items(vec![docs, src]));

        state.update(cx, |state, cx| {
            state.set_selected_index(Some(1), cx);
            assert_eq!(
                state.selected_item().map(|item| item.id.as_str()),
                Some("src")
            );

            // Expanding the earlier root inserts entries before the selected
            // one; the selection must keep pointing at the same item.
            state.reveal_item(&"docs/guide/a".into(), gpui::ScrollStrategy::Top, cx);

            assert_eq!(state.entries.len(), 4);
            assert_eq!(
                state.selected_item().map(|item| item.id.as_str()),
                Some("src"),
                "revealing another item must not move the selection"
            );
        });
    }

    #[gpui::test]
    fn arrow_keys_expand_toward_the_end_edge(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|_, cx| TreeState::new(cx));
        for (direction, expand, collapse) in [
            (LayoutDirection::Ltr, "right", "left"),
            (LayoutDirection::Rtl, "left", "right"),
        ] {
            let press = |key: &str, cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    state.update(cx, |s, cx| match key {
                        "left" => s.on_action_left(&SelectLeft, window, cx),
                        _ => s.on_action_right(&SelectRight, window, cx),
                    })
                });
                state.read_with(cx, |s, _| s.entries.len() > 1)
            };
            cx.update(|_, cx| {
                direction.set_global(cx);
                state.update(cx, |s, cx| {
                    s.set_items(
                        vec![TreeItem::new("src", "src").child(TreeItem::new("lib.rs", "lib.rs"))],
                        cx,
                    );
                    s.set_selected_index(Some(0), cx);
                });
            });
            assert!(
                !press(collapse, cx),
                "{direction:?}: {collapse} keeps it collapsed"
            );
            assert!(press(expand, cx), "{direction:?}: {expand} expands");
            assert!(
                press(expand, cx),
                "{direction:?}: {expand} keeps it expanded"
            );
            assert!(!press(collapse, cx), "{direction:?}: {collapse} collapses");
        }
    }

    #[gpui::test]
    fn the_first_arrow_key_selects_from_the_matching_end(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|_, cx| {
            TreeState::new(cx).items(vec![
                TreeItem::new("a", "a"),
                TreeItem::new("b", "b"),
                TreeItem::new("c", "c"),
            ])
        });
        let press = |key: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| match key {
                    "up" => state.on_action_up(&SelectUp, window, cx),
                    _ => state.on_action_down(&SelectDown, window, cx),
                })
            });
            state.read_with(cx, |state, _| state.selected_index())
        };

        // Nothing is selected yet: Down starts at the first entry and Up at
        // the last, instead of stepping off an unselected start.
        assert_eq!(press("down", cx), Some(0));
        assert_eq!(press("up", cx), Some(2));

        cx.update(|_, cx| state.update(cx, |state, cx| state.set_selected_index(None, cx)));
        assert_eq!(press("up", cx), Some(2));

        // An empty tree has nothing to select, so the arrows leave the
        // selection alone.
        cx.update(|_, cx| state.update(cx, |state, cx| state.set_items(Vec::new(), cx)));
        assert_eq!(press("down", cx), None);
        assert_eq!(press("up", cx), None);
    }

    /// The arrow keys skip a disabled entry, as the pointer path and the
    /// other roving widgets (`Tabs`, `RadioGroup`, the menu) already do, so
    /// the selection never rests on an entry no input can activate.
    #[gpui::test]
    fn arrow_keys_skip_disabled_entries(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|_, cx| TreeState::new(cx));
        cx.update(|_, cx| {
            state.update(cx, |state, cx| {
                state.set_items(
                    vec![
                        TreeItem::new("a", "a"),
                        TreeItem::new("b", "b").disabled(true),
                        TreeItem::new("c", "c"),
                    ],
                    cx,
                );
            });
        });
        let press = |key: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| match key {
                    "up" => state.on_action_up(&SelectUp, window, cx),
                    _ => state.on_action_down(&SelectDown, window, cx),
                })
            });
            state.read_with(cx, |state, _| state.selected_index())
        };

        // Nothing is selected yet: Down starts at the first entry.
        assert_eq!(press("down", cx), Some(0));
        // The disabled middle entry is passed over in both directions, and
        // each end wraps onto the other.
        assert_eq!(press("down", cx), Some(2), "Down skips the disabled entry");
        assert_eq!(press("down", cx), Some(0), "Down wraps");
        assert_eq!(press("up", cx), Some(2), "Up wraps");
        assert_eq!(press("up", cx), Some(0), "Up skips the disabled entry");
    }

    /// Left walks up from a leaf or a closed folder to its parent, as the
    /// docs say, and in RTL Right does.
    #[gpui::test]
    fn the_collapse_arrow_moves_to_the_parent(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|_, cx| TreeState::new(cx));
        let press = |key: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                state.update(cx, |state, cx| match key {
                    "left" => state.on_action_left(&SelectLeft, window, cx),
                    _ => state.on_action_right(&SelectRight, window, cx),
                })
            });
            state.read_with(cx, |state, _| {
                state.selected_item().map(|item| item.id.to_string())
            })
        };

        for (direction, collapse, expand) in [
            (LayoutDirection::Ltr, "left", "right"),
            (LayoutDirection::Rtl, "right", "left"),
        ] {
            cx.update(|_, cx| {
                direction.set_global(cx);
                state.update(cx, |state, cx| {
                    state.set_items(
                        vec![
                            TreeItem::new("a", "a").expanded(true).child(
                                TreeItem::new("a/b", "b")
                                    .expanded(true)
                                    .child(TreeItem::new("a/b/c", "c")),
                            ),
                            TreeItem::new("d", "d")
                                .expanded(true)
                                .disabled(true)
                                .child(TreeItem::new("d/e", "e")),
                        ],
                        cx,
                    );
                    state.set_selected_index(Some(2), cx);
                });
            });

            assert_eq!(
                press(collapse, cx).as_deref(),
                Some("a/b"),
                "{direction:?}: a leaf goes up"
            );
            assert_eq!(
                press(collapse, cx).as_deref(),
                Some("a/b"),
                "{direction:?}: an open folder closes"
            );
            assert_eq!(
                press(collapse, cx).as_deref(),
                Some("a"),
                "{direction:?}: a closed folder goes up"
            );
            assert_eq!(
                press(expand, cx).as_deref(),
                Some("a"),
                "{direction:?}: the expand arrow still only expands"
            );
            assert_eq!(
                press(collapse, cx).as_deref(),
                Some("a"),
                "{direction:?}: then collapses"
            );
            assert_eq!(
                press(collapse, cx).as_deref(),
                Some("a"),
                "{direction:?}: a root stays"
            );

            // A disabled parent is passed over: with no enabled ancestor the
            // selection stays.
            cx.update(|_, cx| state.update(cx, |state, cx| state.set_selected_index(Some(2), cx)));
            assert_eq!(
                press(collapse, cx).as_deref(),
                Some("d/e"),
                "{direction:?}: no enabled ancestor"
            );
        }
    }

    /// A disabled entry is inert for the keyboard as it is for the pointer:
    /// the arrow keys and Confirm must not expand or collapse it.
    #[gpui::test]
    fn a_disabled_entry_ignores_keyboard_expansion(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|_, cx| TreeState::new(cx));
        let collector = cx.new(|cx| EventCollector::new(&state, cx));
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_items(
                    vec![
                        TreeItem::new("src", "src")
                            .disabled(true)
                            .child(TreeItem::new("src/lib.rs", "lib.rs")),
                    ],
                    cx,
                );
                state.set_selected_index(Some(0), cx);
                state.on_action_right(&SelectRight, window, cx);
                state.on_action_left(&SelectLeft, window, cx);
                state.on_action_confirm(&Confirm { secondary: false }, window, cx);
            });
        });

        state.read_with(cx, |state, _| {
            assert_eq!(state.entries.len(), 1, "a disabled entry must not expand");
        });
        let events = collector.read_with(cx, |collector, _| collector.events.borrow().clone());
        assert!(events.is_empty(), "no expansion event: {events:?}");
    }

    struct TreeHarness {
        state: Entity<TreeState>,
        draggable: bool,
    }

    struct DraggedEntry;

    impl Render for DraggedEntry {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Render for TreeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let draggable = self.draggable;
            div().size_full().child(
                Tree::new(&self.state)
                    .size_full()
                    .list_style(StyleRefinement::default().size_full())
                    .item(move |ix, _, _, _, _| {
                        div()
                            .id(("tree-entry", ix))
                            .debug_selector(move || format!("tree-entry-{ix}"))
                            .h(px(20.))
                            .w_full()
                            .when(draggable, |this| {
                                this.on_drag(ix, |_, _, _, cx| cx.new(|_| DraggedEntry))
                            })
                            .into_any_element()
                    }),
            )
        }
    }

    /// Paints a tree of `items` in a test window and returns the center of
    /// its first entry.
    fn open_tree(
        cx: &mut TestAppContext,
        items: Vec<TreeItem>,
        draggable: bool,
    ) -> (Entity<TreeState>, &mut VisualTestContext, Point<Pixels>) {
        let state = cx.new(|cx| TreeState::new(cx).items(items));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| TreeHarness { state, draggable }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let entry = cx
            .debug_bounds("tree-entry-0")
            .expect("the first entry is painted")
            .center();
        (state, cx, entry)
    }

    fn folder() -> TreeItem {
        TreeItem::new("src", "src").child(TreeItem::new("src/lib.rs", "lib.rs"))
    }

    struct CompactTreeHarness {
        state: Entity<TreeState>,
    }

    impl Render for CompactTreeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                Tree::new(&self.state)
                    .w(px(200.))
                    .h(px(100.))
                    .list_style(StyleRefinement::default().size_full())
                    .item(|ix, _, _, _, _| {
                        div()
                            .id(("tree-entry", ix))
                            .debug_selector(move || format!("tree-entry-{ix}"))
                            .h(px(20.))
                            .w_full()
                            .into_any_element()
                    }),
            )
        }
    }

    #[gpui::test]
    fn clicking_an_entry_clears_the_right_clicked_highlight(cx: &mut TestAppContext) {
        let (state, cx, entry) =
            open_tree(cx, vec![folder(), TreeItem::new("readme", "readme")], false);

        cx.simulate_mouse_down(entry, MouseButton::Right, Modifiers::default());
        state.read_with(cx, |state, _| {
            assert_eq!(state.right_clicked_ix, Some(0));
        });

        // A click on another entry (a leaf, which does not rebuild the
        // entries) dismisses the row menu; its outline must go with it.
        let leaf = cx
            .debug_bounds("tree-entry-1")
            .expect("the second entry is painted")
            .center();
        cx.simulate_click(leaf, Modifiers::default());

        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_index(), Some(1));
            assert_eq!(
                state.right_clicked_ix, None,
                "clicking another entry clears the right-click highlight"
            );
        });
    }

    #[gpui::test]
    fn clicking_outside_the_tree_clears_the_right_clicked_highlight(cx: &mut TestAppContext) {
        let state = cx.new(|cx| TreeState::new(cx).items(vec![folder()]));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| CompactTreeHarness { state }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let entry = cx
            .debug_bounds("tree-entry-0")
            .expect("the first entry is painted")
            .center();
        cx.simulate_mouse_down(entry, MouseButton::Right, Modifiers::default());
        state.read_with(cx, |state, _| {
            assert_eq!(state.right_clicked_ix, Some(0));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // A press outside the tree dismisses the row menu; its outline must
        // go with it, as it does in `List`.
        let outside = point(px(400.), px(300.));
        cx.simulate_mouse_down(outside, MouseButton::Left, Modifiers::default());
        state.read_with(cx, |state, _| {
            assert_eq!(state.right_clicked_ix, None);
        });
    }

    #[gpui::test]
    fn the_focus_handle_tells_whether_the_tree_has_focus(cx: &mut TestAppContext) {
        let (state, cx, entry) = open_tree(cx, vec![folder()], false);
        let handle = state.read_with(cx, |state, cx| state.focus_handle(cx));
        cx.update(|window, _| assert!(!handle.is_focused(window)));

        cx.simulate_click(entry, Modifiers::default());
        cx.update(|window, _| assert!(handle.is_focused(window)));
    }

    #[gpui::test]
    fn entries_select_and_toggle_on_click_not_mouse_down(cx: &mut TestAppContext) {
        let (state, cx, entry) = open_tree(cx, vec![folder()], false);

        // A press alone (e.g. the start of a drag) must not select or expand.
        cx.simulate_mouse_down(entry, MouseButton::Left, Modifiers::default());
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_index(), None);
            assert_eq!(state.entries.len(), 1);
        });
        // Releasing away from the entry cancels the click.
        cx.simulate_event(MouseUpEvent {
            position: point(px(10.), px(500.)),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        state.read_with(cx, |state, _| assert_eq!(state.selected_index(), None));

        cx.simulate_click(entry, Modifiers::default());
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_index(), Some(0));
            assert_eq!(state.entries.len(), 2);
        });
    }

    #[gpui::test]
    fn dragging_an_entry_with_on_drag_does_not_select_or_toggle_it(cx: &mut TestAppContext) {
        let (state, cx, entry) = open_tree(cx, vec![folder()], true);

        // Start a drag, then drop it back on the entry it started from.
        cx.simulate_mouse_down(entry, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            entry + point(px(8.), px(0.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_up(entry, MouseButton::Left, Modifiers::default());

        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_index(), None);
            assert_eq!(state.entries.len(), 1);
        });
    }

    #[gpui::test]
    fn right_click_neither_selects_nor_toggles(cx: &mut TestAppContext) {
        let (state, cx, entry) = open_tree(cx, vec![folder()], false);

        cx.simulate_mouse_down(entry, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(entry, MouseButton::Right, Modifiers::default());

        state.read_with(cx, |state, _| {
            assert_eq!(state.right_clicked_ix, Some(0));
            assert_eq!(state.selected_index(), None);
            assert_eq!(state.entries.len(), 1);
        });
    }

    #[gpui::test]
    fn clicking_a_disabled_entry_does_nothing(cx: &mut TestAppContext) {
        let (state, cx, entry) = open_tree(cx, vec![folder().disabled(true)], false);

        cx.simulate_click(entry, Modifiers::default());

        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_index(), None);
            assert_eq!(state.entries.len(), 1);
        });
    }

    #[gpui::test]
    fn toggling_folder_rebuilds_visible_entries(cx: &mut gpui::TestAppContext) {
        let root = TreeItem::new("src", "src").child(TreeItem::new("src/lib.rs", "lib.rs"));
        let state = cx.new(|cx| TreeState::new(cx).items(vec![root]));

        state.update(cx, |state, cx| {
            state.toggle_expand(0, cx);
            assert_eq!(state.entries.len(), 2);
            state.toggle_expand(0, cx);
            assert_eq!(state.entries.len(), 1);
        });
    }

    #[gpui::test]
    fn expansion_events_preserve_ids_and_set_items_stays_silent(cx: &mut gpui::TestAppContext) {
        let root = TreeItem::new("src", "src").child(TreeItem::new("src/lib.rs", "lib.rs"));
        let state = cx.new(|cx| TreeState::new(cx).items(vec![root]));
        let collector = cx.new(|cx| EventCollector::new(&state, cx));

        state.update(cx, |state, cx| {
            state.toggle_expand(0, cx);
            state.toggle_expand(0, cx);
            state.set_items(vec![TreeItem::new("README.md", "README.md")], cx);
        });

        let events = collector.read_with(cx, |collector, _| collector.events.borrow().clone());
        assert_eq!(
            events,
            vec![
                TreeEvent::Expanded("src".into()),
                TreeEvent::Collapsed("src".into()),
            ]
        );
    }

    #[gpui::test]
    fn empty_declared_folder_expands_and_emits_events(cx: &mut TestAppContext) {
        let lazy = TreeItem::new("lazy", "Lazy").folder(true);
        lazy.clone().folder(false);
        assert!(!lazy.is_folder());
        let leaf = TreeItem::new("leaf", "Leaf");
        assert!(!leaf.is_folder());
        assert!(folder().folder(false).is_folder());

        let (state, cx, entry) = open_tree(cx, vec![lazy.clone().folder(true), leaf], false);
        let collector = cx.new(|cx| EventCollector::new(&state, cx));
        cx.update(|_, cx| init(cx));

        cx.simulate_click(entry, Modifiers::default());
        assert!(lazy.is_expanded());
        cx.simulate_click(entry, Modifiers::default());
        assert!(!lazy.is_expanded());

        // A second Right has no child to select and must not move to the next row.
        cx.simulate_keystrokes("right right");
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_index(), Some(0));
            assert!(state.entry(0).unwrap().is_expanded());
        });
        cx.simulate_keystrokes("left");
        assert!(!lazy.is_expanded());
        cx.dispatch_action(Confirm { secondary: false });
        assert!(lazy.is_expanded());

        let leaf = cx
            .debug_bounds("tree-entry-1")
            .expect("the second entry is painted")
            .center();
        cx.simulate_click(leaf, Modifiers::default());
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_index(), Some(1));
            assert!(!state.entry(1).unwrap().is_expanded());
        });

        let events = collector.read_with(cx, |collector, _| collector.events.borrow().clone());
        assert_eq!(
            events,
            vec![
                TreeEvent::Expanded("lazy".into()),
                TreeEvent::Collapsed("lazy".into()),
                TreeEvent::Expanded("lazy".into()),
                TreeEvent::Collapsed("lazy".into()),
                TreeEvent::Expanded("lazy".into()),
            ]
        );
    }

    struct SelectionCounter {
        count: Rc<RefCell<usize>>,
        _subscription: Subscription,
    }

    impl SelectionCounter {
        fn new(state: &Entity<TreeState>, cx: &mut Context<Self>) -> Self {
            let count = Rc::new(RefCell::new(0));
            let captured = count.clone();
            let events = state.read(cx).selection_events().clone();
            let subscription = cx.subscribe(&events, move |_, _, _: &SelectionChange, _| {
                *captured.borrow_mut() += 1;
            });
            Self {
                count,
                _subscription: subscription,
            }
        }
    }

    impl Render for SelectionCounter {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// Paints a multiple-selection tree of `items` and returns the center of
    /// each painted entry.
    fn open_multiple_tree(
        cx: &mut TestAppContext,
        items: Vec<TreeItem>,
    ) -> (
        Entity<TreeState>,
        &mut VisualTestContext,
        Vec<Point<Pixels>>,
    ) {
        let state = cx.new(|cx| TreeState::new(cx).multiple(true).items(items));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| TreeHarness {
                state,
                draggable: false,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let len = state.read_with(cx, |state, _| state.entries.len());
        let entries = [
            "tree-entry-0",
            "tree-entry-1",
            "tree-entry-2",
            "tree-entry-3",
            "tree-entry-4",
        ][..len]
            .iter()
            .map(|selector| {
                cx.debug_bounds(selector)
                    .expect("the entry is painted")
                    .center()
            })
            .collect();
        (state, cx, entries)
    }

    fn leaves(count: usize) -> Vec<TreeItem> {
        (0..count)
            .map(|ix| TreeItem::new(format!("leaf-{ix}"), format!("leaf {ix}")))
            .collect()
    }

    #[gpui::test]
    fn multiple_selection_toggles_and_extends_with_modifier_clicks(cx: &mut TestAppContext) {
        let (state, cx, entries) = open_multiple_tree(cx, leaves(5));
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
        let selected =
            |cx: &mut VisualTestContext| state.read_with(cx, |state, _| state.selected_indices());

        cx.simulate_click(entries[1], Modifiers::default());
        assert_eq!(selected(cx), vec![1]);
        cx.simulate_click(entries[3], secondary);
        assert_eq!(selected(cx), vec![1, 3], "secondary-click adds");
        cx.simulate_click(entries[1], secondary);
        assert_eq!(selected(cx), vec![3], "secondary-click removes");
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_index()),
            None,
            "the lead was removed, so no single entry is selected"
        );

        // Shift extends from the anchor, the last secondary-clicked entry.
        cx.simulate_click(entries[4], Modifiers::shift());
        assert_eq!(selected(cx), vec![1, 2, 3, 4]);
        cx.simulate_click(entries[2], Modifiers::shift());
        assert_eq!(
            selected(cx),
            vec![1, 2],
            "a new Shift range replaces the old"
        );

        cx.simulate_click(entries[0], Modifiers::default());
        assert_eq!(
            selected(cx),
            vec![0],
            "a plain click selects only its entry"
        );
    }

    #[gpui::test]
    fn a_modified_click_on_a_folder_selects_without_expanding(cx: &mut TestAppContext) {
        let (state, cx, entries) =
            open_multiple_tree(cx, vec![TreeItem::new("readme", "readme"), folder()]);
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));

        cx.simulate_click(entries[1], secondary);
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_indices(), vec![1]);
            assert_eq!(state.entries.len(), 2, "the folder stays collapsed");
        });

        cx.simulate_click(entries[1], Modifiers::default());
        state.read_with(cx, |state, _| {
            assert_eq!(state.entries.len(), 3, "a plain click still expands");
        });
    }

    #[gpui::test]
    fn single_selection_treats_a_secondary_click_as_a_plain_click(cx: &mut TestAppContext) {
        let (state, cx, entry) = open_tree(cx, vec![folder()], false);
        let events = cx.new(|cx| SelectionCounter::new(&state, cx));
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));

        cx.simulate_click(entry, secondary);
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_indices(), vec![0]);
            assert_eq!(state.entries.len(), 2, "the folder expands as before");
        });
        assert_eq!(
            *events
                .read_with(cx, |events, _| events.count.clone())
                .borrow(),
            0
        );
    }

    #[gpui::test]
    fn shift_arrows_extend_from_the_anchor_and_select_all_selects_every_entry(
        cx: &mut TestAppContext,
    ) {
        let (state, cx) = cx.add_window_view(|_, cx| TreeState::new(cx).multiple(true));
        let mut items = leaves(5);
        items[3] = TreeItem::new("leaf-3", "leaf 3").disabled(true);
        let act =
            |cx: &mut VisualTestContext,
             f: &dyn Fn(&mut TreeState, &mut Window, &mut Context<TreeState>)| {
                cx.update(|window, cx| state.update(cx, |state, cx| f(state, window, cx)));
                state.read_with(cx, |state, _| state.selected_indices())
            };
        cx.update(|_, cx| state.update(cx, |state, cx| state.set_items(items, cx)));

        act(cx, &|state, _, cx| state.set_selected_index(Some(1), cx));
        assert_eq!(
            act(cx, &|state, window, cx| state.on_action_extend_down(
                &ExtendSelectionDown,
                window,
                cx
            )),
            vec![1, 2]
        );
        assert_eq!(
            act(cx, &|state, window, cx| state.on_action_extend_down(
                &ExtendSelectionDown,
                window,
                cx
            )),
            vec![1, 2, 4],
            "the lead skips the disabled entry, which the range leaves out"
        );
        assert_eq!(
            act(cx, &|state, window, cx| state.on_action_extend_down(
                &ExtendSelectionDown,
                window,
                cx
            )),
            vec![1, 2, 4],
            "the range stops at the last entry instead of wrapping"
        );
        assert_eq!(
            act(cx, &|state, window, cx| state.on_action_extend_up(
                &ExtendSelectionUp,
                window,
                cx
            )),
            vec![1, 2]
        );
        assert_eq!(
            act(cx, &|state, window, cx| state.on_action_down(
                &SelectDown,
                window,
                cx
            )),
            vec![4],
            "a plain arrow selects only the next entry"
        );
        assert_eq!(
            act(cx, &|state, window, cx| state
                .on_action_select_all(&SelectAll, window, cx)),
            vec![0, 1, 2, 4],
            "Select All leaves out the disabled entry"
        );
    }

    /// A disabled entry is never selected: a Shift range or Select All that
    /// spans it leaves it out, as `NSTableView` leaves out a row that cannot
    /// be selected.
    #[gpui::test]
    fn a_disabled_entry_is_never_selected(cx: &mut TestAppContext) {
        let mut items = leaves(4);
        items[2] = TreeItem::new("leaf-2", "leaf 2").disabled(true);
        let (state, cx, entries) = open_multiple_tree(cx, items);
        let events = cx.new(|cx| SelectionCounter::new(&state, cx));
        let count = events.read_with(cx, |events, _| events.count.clone());
        let selected =
            |cx: &mut VisualTestContext| state.read_with(cx, |state, _| state.selected_indices());

        cx.simulate_click(entries[0], Modifiers::default());
        cx.simulate_click(entries[3], Modifiers::shift());
        assert_eq!(selected(cx), vec![0, 1, 3], "the Shift range skips it");
        assert!(
            !state.read_with(cx, |state, _| state.is_entry_selected(2)),
            "nor is it drawn selected"
        );

        // Every enabled entry is already selected, so Select All changes
        // nothing a user can see.
        let before = *count.borrow();
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.on_action_select_all(&SelectAll, window, cx)
            })
        });
        assert_eq!(selected(cx), vec![0, 1, 3]);
        assert_eq!(*count.borrow(), before, "no event for a disabled entry");

        cx.update(|_, cx| state.update(cx, |state, cx| state.set_selected_indices([2], cx)));
        assert_eq!(selected(cx), Vec::<usize>::new(), "nor can code select it");
        assert_eq!(state.read_with(cx, |state, _| state.selected_index()), None);
    }

    /// Home and End select only the first and last visible entry that is not
    /// disabled, and scroll to it.
    #[gpui::test]
    fn home_and_end_select_the_first_and_last_enabled_entry(cx: &mut TestAppContext) {
        cx.update(init);
        for multiple in [false, true] {
            let mut items = leaves(10);
            items[0] = TreeItem::new("leaf-0", "leaf 0").disabled(true);
            // Its child is hidden, so End stops at the folder itself.
            items[8] = folder();
            items[9] = TreeItem::new("leaf-9", "leaf 9").disabled(true);
            let state = cx.new(|cx| TreeState::new(cx).multiple(multiple).items(items));
            let (_, cx) = cx.add_window_view({
                let state = state.clone();
                move |_, _| CompactTreeHarness { state }
            });
            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    state.set_selected_indices([2, 3], cx);
                    state.focus(window, cx);
                });
                window.draw(cx).clear(cx);
            });
            assert!(cx.debug_bounds("tree-entry-8").is_none(), "scrolled out");

            for (key, ix, selector) in [("end", 8, "tree-entry-8"), ("home", 1, "tree-entry-1")] {
                cx.simulate_keystrokes(key);
                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert_eq!(
                    state.read_with(cx, |state, _| state.selected_indices()),
                    vec![ix],
                    "{key}, multiple: {multiple}"
                );
                assert!(
                    cx.debug_bounds(selector).is_some(),
                    "{key} scrolls to it, multiple: {multiple}"
                );
            }
        }
    }

    /// Home and End stay key bindings of the tree: they win over those of the
    /// page around it, and an app can turn them off.
    #[gpui::test]
    fn home_and_end_can_be_rebound(cx: &mut TestAppContext) {
        gpui::actions!(tree_test, [PageEdge]);

        struct PageHarness {
            state: Entity<TreeState>,
            actions: Rc<RefCell<usize>>,
            keys: Rc<RefCell<usize>>,
        }

        impl Render for PageHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (actions, keys) = (self.actions.clone(), self.keys.clone());
                div()
                    .key_context("Page")
                    .size_full()
                    .on_action(move |_: &PageEdge, _, _| *actions.borrow_mut() += 1)
                    .on_key_down(move |_, _, _| *keys.borrow_mut() += 1)
                    .child(Tree::new(&self.state).size_full())
            }
        }

        cx.update(|cx| {
            init(cx);
            cx.bind_keys(["home", "end"].map(|key| KeyBinding::new(key, PageEdge, Some("Page"))));
        });
        let state = cx.new(|cx| TreeState::new(cx).items(leaves(3)));
        let (actions, keys) = (Rc::new(RefCell::new(0)), Rc::new(RefCell::new(0)));
        let (_, cx) = cx.add_window_view({
            let (state, actions, keys) = (state.clone(), actions.clone(), keys.clone());
            move |_, _| PageHarness {
                state,
                actions,
                keys,
            }
        });
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
            window.draw(cx).clear(cx);
        });

        for (key, ix) in [("end", 2), ("home", 0)] {
            cx.simulate_keystrokes(key);
            assert_eq!(
                state.read_with(cx, |state, _| state.selected_index()),
                Some(ix),
                "{key}"
            );
        }
        assert_eq!(*actions.borrow(), 0, "the bindings of the tree win");
        assert_eq!(*keys.borrow(), 0, "the tree took the keys");

        cx.update(|_, cx| {
            cx.bind_keys(
                ["home", "end"].map(|key| KeyBinding::new(key, gpui::NoAction, Some(CONTEXT))),
            );
        });
        state.update(cx, |state, cx| state.set_selected_index(Some(1), cx));
        cx.simulate_keystrokes("home end");
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_index()),
            Some(1),
            "turned off in the tree"
        );
        assert_eq!(*keys.borrow(), 2, "the keys go on to the page");
    }

    #[gpui::test]
    fn typing_selects_the_next_entry_whose_label_starts_with_the_letters(cx: &mut TestAppContext) {
        cx.update(init);
        let mut items = vec![
            TreeItem::new("src", "src").child(TreeItem::new("src/notes", "notes")),
            TreeItem::new("new-york", "New York"),
            TreeItem::new("new-delhi", "New Delhi"),
            TreeItem::new("nested", "nested").disabled(true),
        ];
        items.extend(leaves(6));
        items.push(TreeItem::new("nice", "Nice"));
        let state = cx.new(|cx| TreeState::new(cx).items(items));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| CompactTreeHarness { state }
        });
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
            window.draw(cx).clear(cx);
        });
        let selected = |cx: &mut VisualTestContext| {
            state.read_with(cx, |state, _| {
                state.selected_item().map(|item| item.id.to_string())
            })
        };
        // The note in the closed folder and the disabled entry are passed
        // over, and the last entry is followed by the first again.
        for expected in ["new-york", "new-delhi", "nice", "new-york"] {
            cx.simulate_keystrokes("n");
            assert_eq!(selected(cx).as_deref(), Some(expected));
        }

        cx.executor().advance_clock(TYPE_SELECT_TIMEOUT);
        cx.simulate_keystrokes("s");
        assert_eq!(selected(cx).as_deref(), Some("src"), "a pause starts over");

        cx.executor().advance_clock(TYPE_SELECT_TIMEOUT);
        cx.simulate_keystrokes("n e w");
        assert_eq!(
            selected(cx).as_deref(),
            Some("new-york"),
            "it still matches"
        );
        cx.simulate_keystrokes("space d");
        assert_eq!(selected(cx).as_deref(), Some("new-delhi"));
        cx.simulate_keystrokes("x");
        assert_eq!(selected(cx).as_deref(), Some("new-delhi"), "no match");

        cx.executor().advance_clock(TYPE_SELECT_TIMEOUT);
        cx.simulate_keystrokes("ctrl-s space");
        assert_eq!(selected(cx).as_deref(), Some("new-delhi"), "not letters");

        cx.simulate_keystrokes("n i");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(selected(cx).as_deref(), Some("nice"));
        assert!(cx.debug_bounds("tree-entry-10").is_some(), "scrolled to");
    }

    /// Letters typed in a control inside an entry stay with that control.
    #[gpui::test]
    fn typing_inside_an_entry_does_not_move_the_selection(cx: &mut TestAppContext) {
        struct RenameHarness {
            state: Entity<TreeState>,
            rename: FocusHandle,
            typed: Rc<RefCell<usize>>,
        }

        impl Render for RenameHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let rename = self.rename.clone();
                let typed = self.typed.clone();
                div()
                    .size_full()
                    .on_key_down(move |_, _, _| *typed.borrow_mut() += 1)
                    .child(
                        Tree::new(&self.state)
                            .size_full()
                            .list_style(StyleRefinement::default().size_full())
                            .item(move |ix, _, _, _, _| {
                                div()
                                    .h(px(20.))
                                    .when(ix == 0, |this| this.track_focus(&rename))
                                    .into_any_element()
                            }),
                    )
            }
        }

        let state = cx.new(|cx| TreeState::new(cx).items(leaves(2)));
        let rename = cx.update(|cx| cx.focus_handle());
        let typed = Rc::new(RefCell::new(0));
        let (_, cx) = cx.add_window_view({
            let (state, rename, typed) = (state.clone(), rename.clone(), typed.clone());
            move |_, _| RenameHarness {
                state,
                rename,
                typed,
            }
        });
        cx.update(|window, cx| {
            rename.focus(window, cx);
            window.draw(cx).clear(cx);
        });

        cx.simulate_keystrokes("l");
        assert_eq!(state.read_with(cx, |state, _| state.selected_index()), None);
        assert_eq!(*typed.borrow(), 1, "the key goes on");

        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.focus(window, cx));
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("l");
        assert_eq!(
            state.read_with(cx, |state, _| state.selected_index()),
            Some(0)
        );
        assert_eq!(*typed.borrow(), 1, "the tree took the key");
    }

    #[gpui::test]
    fn multiple_selection_follows_items_when_folders_expand(cx: &mut TestAppContext) {
        let docs = TreeItem::new("docs", "docs")
            .child(TreeItem::new("docs/guide", "guide").child(TreeItem::new("docs/guide/a", "a")));
        let src = TreeItem::new("src", "src");
        let state = cx.new(|cx| TreeState::new(cx).multiple(true).items(vec![docs, src]));

        state.update(cx, |state, cx| {
            state.set_selected_indices([0, 1], cx);
            assert_eq!(state.selected_indices(), vec![0, 1]);

            // Expanding the first root inserts entries before "src"; the
            // selection keeps both items at their new indices.
            state.reveal_item(&"docs/guide/a".into(), gpui::ScrollStrategy::Top, cx);
            assert_eq!(state.entries.len(), 4);
            assert_eq!(state.selected_indices(), vec![0, 3]);
            assert_eq!(state.selected_index(), Some(3), "the lead is the last item");

            // Collapsing hides a selected entry; expanding shows it again.
            state.set_selected_indices([0, 2], cx);
            state.toggle_expand(1, cx);
            assert_eq!(state.selected_indices(), vec![0]);
            state.toggle_expand(1, cx);
            assert_eq!(state.selected_indices(), vec![0, 2]);

            // A single selection replaces the set.
            state.set_selected_index(Some(3), cx);
            assert_eq!(state.selected_indices(), vec![3]);
        });
    }

    #[gpui::test]
    fn selection_events_fire_only_when_the_selection_changes(cx: &mut TestAppContext) {
        let (state, cx, entries) = open_multiple_tree(cx, leaves(3));
        let events = cx.new(|cx| SelectionCounter::new(&state, cx));
        let count = events.read_with(cx, |events, _| events.count.clone());

        cx.simulate_click(entries[0], Modifiers::default());
        assert_eq!(*count.borrow(), 1);
        cx.simulate_click(entries[0], Modifiers::default());
        assert_eq!(*count.borrow(), 1, "clicking the only selected entry again");

        cx.update(|_, cx| {
            state.update(cx, |state, cx| {
                state.set_selected_indices([0], cx);
                state.set_selected_indices([0, 2], cx);
                state.set_selected_indices([0, 2], cx);
            })
        });
        assert_eq!(*count.borrow(), 2);

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.on_action_select_all(&SelectAll, window, cx);
                state.on_action_select_all(&SelectAll, window, cx);
            })
        });
        assert_eq!(*count.borrow(), 3);
    }
}
