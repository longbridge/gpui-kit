use crate::TestSupportExt as _;
use gpui::StatefulInteractiveElement as _;
use std::{cell::RefCell, collections::BTreeSet, ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, Modifiers, MouseButton, ParentElement, Render,
    RenderOnce, SharedString, StyleRefinement, Styled, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, uniform_list,
};

use crate::{
    LayoutDirection,
    actions::{Confirm, SelectDown, SelectLeft, SelectRight, SelectUp},
    styled::StyledExt as _,
};

const CONTEXT: &str = "Tree";

#[doc(hidden)]
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(CONTEXT)),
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
    right_clicked: bool,
}

impl TreeEntryState {
    #[inline]
    pub fn is_selected(self) -> bool {
        self.selected
    }

    #[inline]
    pub fn is_right_clicked(self) -> bool {
        self.right_clicked
    }
}

type RenderItem = dyn Fn(usize, &TreeEntry, TreeEntryState, &mut Window, &mut App) -> AnyElement;

/// Behavior and interaction state for a virtualized tree.
pub struct TreeState {
    focus_handle: FocusHandle,
    entries: Vec<TreeEntry>,
    scroll_handle: UniformListScrollHandle,
    selected_ix: Option<usize>,
    /// Every selected entry. `selected_ix` is the one the keyboard acts on.
    selected_ixs: BTreeSet<usize>,
    right_clicked_ix: Option<usize>,
    render_item: Rc<RenderItem>,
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
            selected_ixs: BTreeSet::new(),
            right_clicked_ix: None,
            render_item: Rc::new(|_, _, _, _, _| div().into_any_element()),
            list_style: StyleRefinement::default(),
        }
    }

    pub fn items(mut self, items: impl Into<Vec<TreeItem>>) -> Self {
        self.replace_items(items.into());
        self
    }

    pub fn set_items(&mut self, items: impl Into<Vec<TreeItem>>, cx: &mut Context<Self>) {
        self.replace_items(items.into());
        self.select_single(None);
        self.right_clicked_ix = None;
        cx.notify();
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected_ix
    }

    /// Every selected entry, in tree order.
    ///
    /// A plain click or the arrow keys leave one entry here; a click with the
    /// platform's secondary modifier (Ctrl on Linux and Windows, Command on
    /// macOS), or [`Self::toggle_selected_index`], adds and removes entries.
    pub fn selected_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.selected_ixs.iter().copied()
    }

    /// Whether the entry at `ix` is selected.
    pub fn is_index_selected(&self, ix: usize) -> bool {
        self.selected_ixs.contains(&ix)
    }

    /// Selects exactly `indices`, ignoring any past the end of the tree.
    ///
    /// The first valid index becomes the entry the keyboard acts on.
    pub fn set_selected_indices(
        &mut self,
        indices: impl IntoIterator<Item = usize>,
        cx: &mut Context<Self>,
    ) {
        let len = self.entries.len();
        self.selected_ixs = indices.into_iter().filter(|ix| *ix < len).collect();
        self.selected_ix = self.selected_ixs.first().copied();
        cx.notify();
    }

    /// Adds `ix` to the selection, or removes it when it is already selected.
    ///
    /// Adding an entry makes it the keyboard selection. Removing the
    /// keyboard selection moves it to the first remaining entry.
    pub fn toggle_selected_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.entries.len() {
            return;
        }
        self.toggle_selection(ix);
        cx.notify();
    }

    fn toggle_selection(&mut self, ix: usize) {
        if self.selected_ixs.remove(&ix) {
            if self.selected_ix == Some(ix) {
                self.selected_ix = self.selected_ixs.first().copied();
            }
        } else {
            self.selected_ixs.insert(ix);
            self.selected_ix = Some(ix);
        }
    }

    /// Replaces the selection with `ix`, keeping the two selection fields in
    /// step. `None` clears it.
    fn select_single(&mut self, ix: Option<usize>) {
        self.selected_ix = ix;
        self.selected_ixs.clear();
        if let Some(ix) = ix {
            self.selected_ixs.insert(ix);
        }
    }

    pub fn set_selected_index(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        self.select_single(ix);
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
        self.select_single(ix);
        cx.notify();
    }

    pub fn selected_item(&self) -> Option<&TreeItem> {
        self.selected_ix
            .and_then(|ix| self.entries.get(ix).map(TreeEntry::item))
    }

    pub fn selected_entry(&self) -> Option<&TreeEntry> {
        self.selected_ix.and_then(|ix| self.entries.get(ix))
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
        let selected_ids = self
            .selected_ixs
            .iter()
            .filter_map(|ix| self.entries.get(*ix))
            .map(|entry| entry.item.id.clone())
            .collect::<Vec<_>>();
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

        self.selected_ixs = selected_ids
            .iter()
            .filter_map(|id| self.index_of(id))
            .collect();
        self.selected_ix = selected_id
            .and_then(|id| self.index_of(&id))
            .or_else(|| self.selected_ixs.first().copied());
        self.right_clicked_ix = right_clicked_id.and_then(|id| self.index_of(&id));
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
    fn on_action_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let expand = LayoutDirection::global(cx).is_rtl();
        self.set_selected_expanded(expand, cx);
    }

    fn on_action_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let expand = !LayoutDirection::global(cx).is_rtl();
        self.set_selected_expanded(expand, cx);
    }

    fn set_selected_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if let Some(ix) = self.selected_ix
            && self
                .entries
                .get(ix)
                .is_some_and(|entry| entry.is_folder() && entry.is_expanded() != expanded)
        {
            self.toggle_expand(ix, cx);
            cx.notify();
        }
    }

    fn on_action_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.select_adjacent_entry(false, cx);
    }

    fn on_action_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.select_adjacent_entry(true, cx);
    }

    /// Select the next enabled entry in the asked direction, wrapping at the
    /// ends.
    ///
    /// A disabled entry is skipped, as the pointer path and the other roving
    /// widgets (`Tabs`, `RadioGroup`, the menu) already skip theirs: the
    /// selection must not rest on an entry nothing can activate. When every
    /// entry is disabled the selection stays where it is.
    fn select_adjacent_entry(&mut self, forward: bool, cx: &mut Context<Self>) {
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
                self.select_single(Some(ix));
                self.scroll_handle.scroll_to_item(
                    ix,
                    if forward {
                        gpui::ScrollStrategy::Bottom
                    } else {
                        gpui::ScrollStrategy::Top
                    },
                );
                cx.notify();
                return;
            }
            ix = (ix + step) % len;
        }
    }

    fn on_entry_click(&mut self, ix: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        // The click closes the row menu, so its outline goes with it.
        self.right_clicked_ix = None;
        // Ctrl/Command extends the selection; a plain click replaces it and
        // keeps the existing expand-on-click behavior.
        if modifiers.secondary(cx) {
            self.toggle_selection(ix);
            cx.notify();
            return;
        }
        self.select_single(Some(ix));
        self.toggle_expand(ix, cx);
        cx.notify();
    }
}

impl Render for TreeState {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render_item = self.render_item.clone();
        uniform_list("entries", self.entries.len(), {
            cx.processor(move |state, visible_range: Range<usize>, window, cx| {
                visible_range
                    .map(|ix| {
                        let entry = &state.entries[ix];
                        let entry_state = TreeEntryState {
                            selected: state.selected_ixs.contains(&ix),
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
                            .when(!entry.is_disabled(), |this| {
                                // Select and toggle on a full click, like `List` and `Table`
                                // rows, so a press that is dragged away leaves the entry alone.
                                this.on_click(cx.listener(
                                    move |state, event: &ClickEvent, _, cx| {
                                        state.on_entry_click(ix, event.modifiers(), cx);
                                    },
                                ))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |state, _, _, cx| {
                                        state.right_clicked_ix = Some(ix);
                                        cx.notify();
                                    }),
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
    render_item: Rc<RenderItem>,
}

impl Tree {
    pub fn new(state: &Entity<TreeState>) -> Self {
        Self {
            id: ElementId::Name(format!("tree-{}", state.entity_id()).into()),
            state: state.clone(),
            style: StyleRefinement::default(),
            list_style: StyleRefinement::default(),
            render_item: Rc::new(|_, _, _, _, _| div().into_any_element()),
        }
    }

    /// Supplies the application-owned content for each visible entry.
    pub fn item<R>(mut self, render_item: R) -> Self
    where
        R: Fn(usize, &TreeEntry, TreeEntryState, &mut Window, &mut App) -> AnyElement + 'static,
    {
        self.render_item = Rc::new(render_item);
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

impl RenderOnce for Tree {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (focus_handle, right_clicked) = {
            let state = self.state.read(cx);
            (state.focus_handle.clone(), state.right_clicked_ix.is_some())
        };
        self.state.update(cx, |state, _| {
            state.render_item = self.render_item;
            state.list_style = self.list_style;
        });

        div()
            .id(self.id)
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
            .track_focus(&focus_handle)
            .on_action(window.listener_for(&self.state, TreeState::on_action_confirm))
            .on_action(window.listener_for(&self.state, TreeState::on_action_left))
            .on_action(window.listener_for(&self.state, TreeState::on_action_right))
            .on_action(window.listener_for(&self.state, TreeState::on_action_up))
            .on_action(window.listener_for(&self.state, TreeState::on_action_down))
            .child(self.state)
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, Modifiers, MouseUpEvent, Pixels, Point, Subscription, TestAppContext,
        VisualTestContext, point, px,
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
    fn multi_selection_survives_a_rebuild_by_item_id(cx: &mut gpui::TestAppContext) {
        let docs = TreeItem::new("docs", "docs")
            .child(TreeItem::new("docs/guide", "guide").child(TreeItem::new("docs/guide/a", "a")));
        let src = TreeItem::new("src", "src");
        let state = cx.new(|cx| TreeState::new(cx).items(vec![docs, src]));
        let selected_ids = |state: &TreeState| {
            state
                .selected_indices()
                .map(|ix| state.entries[ix].item.id.to_string())
                .collect::<Vec<_>>()
        };

        state.update(cx, |state, cx| {
            state.set_selected_indices([0, 1], cx);
            assert_eq!(selected_ids(state), ["docs", "src"]);
            assert_eq!(state.selected_index(), Some(0));

            // Expanding the first root inserts entries before "src"; both
            // selected ids must keep their selection at their new indices.
            state.reveal_item(&"docs/guide/a".into(), gpui::ScrollStrategy::Top, cx);
            assert_eq!(state.entries.len(), 4);
            assert_eq!(selected_ids(state), ["docs", "src"]);
            assert_eq!(state.selected_indices().collect::<Vec<_>>(), [0, 3]);

            // A single selection replaces the set.
            state.set_selected_index(Some(2), cx);
            assert_eq!(state.selected_indices().collect::<Vec<_>>(), [2]);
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

    struct SelectionCaptureHarness {
        state: Entity<TreeState>,
        seen: Rc<RefCell<Vec<bool>>>,
    }

    impl Render for SelectionCaptureHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let seen = self.seen.clone();
            div().size_full().child(
                Tree::new(&self.state)
                    .size_full()
                    .list_style(StyleRefinement::default().size_full())
                    .item(move |ix, _, entry_state, _, _| {
                        seen.borrow_mut()[ix] = entry_state.is_selected();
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

    /// A click with the platform's secondary modifier adds an entry to the
    /// selection instead of replacing it, so an application can select
    /// several rows at once (#2266).
    #[gpui::test]
    fn secondary_click_toggles_entries_in_a_multi_selection(cx: &mut TestAppContext) {
        let items = vec![
            TreeItem::new("a", "a"),
            TreeItem::new("b", "b"),
            TreeItem::new("c", "c"),
        ];
        let state = cx.new(|cx| TreeState::new(cx).items(items));
        let seen = Rc::new(RefCell::new(vec![false; 3]));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            let seen = seen.clone();
            move |_, _| SelectionCaptureHarness { state, seen }
        });

        let draw = |cx: &mut VisualTestContext, seen: &Rc<RefCell<Vec<bool>>>| {
            seen.borrow_mut().fill(false);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        };
        let entry = |cx: &mut VisualTestContext, ix: usize| {
            let selector = ["tree-entry-0", "tree-entry-1", "tree-entry-2"][ix];
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("entry {ix} is painted"))
                .center()
        };
        let secondary = Modifiers {
            control: cfg!(not(target_os = "macos")),
            platform: cfg!(target_os = "macos"),
            ..Default::default()
        };

        draw(cx, &seen);
        let first = entry(cx, 0);
        cx.simulate_click(first, Modifiers::default());
        draw(cx, &seen);
        assert_eq!(&*seen.borrow(), &[true, false, false]);

        let second = entry(cx, 1);
        cx.simulate_click(second, secondary);
        draw(cx, &seen);
        assert_eq!(
            &*seen.borrow(),
            &[true, true, false],
            "the second click extends the selection"
        );

        let first = entry(cx, 0);
        cx.simulate_click(first, secondary);
        draw(cx, &seen);
        assert_eq!(
            &*seen.borrow(),
            &[false, true, false],
            "clicking a selected entry again removes it"
        );

        let third = entry(cx, 2);
        cx.simulate_click(third, Modifiers::default());
        draw(cx, &seen);
        assert_eq!(&*seen.borrow(), &[false, false, true]);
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
}
