use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement as _, SharedString, Styled as _, Task,
    Window,
};

use crate::{
    ActiveTheme as _, Icon, IconName, IndexPath, Selectable, SelectionKey, h_flex,
    list::{ListState, loading::Loading},
};

/// A delegate for the List.
#[allow(unused)]
pub trait ListDelegate: Sized + 'static {
    type Item: Selectable + IntoElement;

    /// When Query Input change, this method will be called.
    /// You can perform search here.
    fn perform_search(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        Task::ready(())
    }

    /// Return the number of sections in the list, default is 1.
    ///
    /// Min value is 1.
    fn sections_count(&self, cx: &App) -> usize {
        1
    }

    /// Return the number of items in the section at the given index.
    ///
    /// NOTE: Only the sections with items_count > 0 will be rendered. If the section has 0 items,
    /// the section header and footer will also be skipped.
    fn items_count(&self, section: usize, cx: &App) -> usize;

    /// Render the item at the given index.
    ///
    /// Return None will skip the item.
    ///
    /// NOTE: Every item should have same height, unless
    /// [`Self::variable_item_height`] returns true.
    fn render_item(
        &mut self,
        ix: IndexPath,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item>;

    /// Return true to size each item to its own content instead of one item's
    /// height, default is false.
    ///
    /// Items are measured at the list's width, so content that wraps makes its
    /// item taller. Those in view are measured on every render and the others
    /// over the next frames, again when one in view changed its height, so
    /// [`Self::render_item`] is also called for items that are not drawn.
    /// Section headers and footers keep one height each.
    fn variable_item_height(&self, cx: &App) -> bool {
        false
    }

    /// Return the accessible name of the item at the given index, default is None.
    ///
    /// The name goes on the row that carries the list item role, so assistive
    /// technology reads it instead of an unnamed row.
    fn item_accessibility_label(&self, ix: IndexPath, cx: &App) -> Option<SharedString> {
        None
    }

    /// Return a stable identity for the item at the given index, such as a
    /// database id, so a [multiple selection](ListState::multiple) follows
    /// its items through a search. Items a search hides keep their
    /// selection and show it again when a later search brings them back.
    ///
    /// Return a key for every item or for none: whether the first item has
    /// one decides how the whole list is stored. Prefer `u64` ids; a key
    /// built from a position can match another item's position.
    ///
    /// Called once per visible item while painting a multiple selection, so
    /// it must be O(1) and must not allocate: never `format!` a key here.
    /// Returns `None` by default, which keeps the selection on item
    /// positions.
    fn item_key(&self, ix: IndexPath, cx: &App) -> Option<SelectionKey> {
        None
    }

    /// Return true if the item at the given index cannot be selected, default
    /// is false.
    ///
    /// A disabled item ignores clicks, the arrow keys pass over it, and a
    /// [multiple selection](ListState::multiple) never includes it, though a
    /// Select All or Shift range spans it. Return the same value the item
    /// gives `ListItem::disabled`. Called once per visible item while
    /// painting, so it must be O(1).
    fn is_item_disabled(&self, ix: IndexPath, cx: &App) -> bool {
        false
    }

    /// Render the section header at the given index, default is None.
    ///
    /// NOTE: Every header should have same height.
    fn render_section_header(
        &mut self,
        section: usize,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        None::<AnyElement>
    }

    /// Render the section footer at the given index, default is None.
    ///
    /// NOTE: Every footer should have same height.
    fn render_section_footer(
        &mut self,
        section: usize,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        None::<AnyElement>
    }

    /// Return a Element to show when list is empty.
    fn render_empty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        h_flex()
            .size_full()
            .justify_center()
            .text_color(cx.theme().muted_foreground.opacity(0.6))
            .child(Icon::new(IconName::Inbox).size_12())
            .into_any_element()
    }

    /// Returns Some(AnyElement) to render the initial state of the list.
    ///
    /// This can be used to show a view for the list before the user has
    /// interacted with it.
    ///
    /// For example: The last search results, or the last selected item.
    ///
    /// Default is None, that means no initial state.
    fn render_initial(
        &mut self,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<AnyElement> {
        None
    }

    /// Returns the loading state to show the loading view.
    fn loading(&self, cx: &App) -> bool {
        false
    }

    /// Returns a Element to show when loading, default is built-in Skeleton
    /// loading view.
    fn render_loading(
        &mut self,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        Loading
    }

    /// Set the selected index, just store the ix, don't confirm.
    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    );

    /// Set the index of the item that has been right clicked.
    fn set_right_clicked_index(
        &mut self,
        ix: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
    }

    /// Set the confirm and give the selected index,
    /// this is means user have clicked the item or pressed Enter.
    ///
    /// This will always to `set_selected_index` before confirm.
    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
    }

    /// Cancel the selection, e.g.: Pressed ESC.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<ListState<Self>>) {}

    /// Return true to enable load more data when scrolling to the bottom.
    ///
    /// Default: false
    fn has_more(&self, cx: &App) -> bool {
        false
    }

    /// Returns a threshold value (n entities), of course,
    /// when scrolling to the bottom, the remaining number of rows
    /// triggers `load_more`.
    ///
    /// This should smaller than the total number of first load rows.
    ///
    /// Default: 20 entities (section header, footer and row)
    fn load_more_threshold(&self) -> usize {
        20
    }

    /// Load more data when the table is scrolled to the bottom.
    ///
    /// This will performed in a background task.
    ///
    /// This is always called when the table is near the bottom,
    /// so you must check if there is more data to load or lock
    /// the loading state.
    fn load_more(&mut self, window: &mut Window, cx: &mut Context<ListState<Self>>) {}
}
