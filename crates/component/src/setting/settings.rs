use std::ops::Range;

use crate::{
    ActiveTheme as _, Collapsible, Icon, IconName, Sizable, Size, StyledExt,
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    group_box::GroupBoxVariant,
    h_resizable,
    input::{Escape, Input, InputEvent, InputState},
    resizable_panel,
    setting::{
        SettingPage,
        reveal::{HIGHLIGHT_HOLD, ItemLocation, RevealedItem},
    },
    sidebar::{Sidebar, SidebarGroup, SidebarItem, SidebarMenu, SidebarMenuItem},
};
use gpui::{
    App, AppContext as _, Axis, Context, ElementId, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString,
    StyleRefinement, Styled, Subscription, Task, Window, container_query, div,
    prelude::FluentBuilder as _, px, relative,
};
use rust_i18n::t;

const STACKED_LAYOUT_MAX_WIDTH: Pixels = px(480.);

/// The settings structure containing multiple pages for app settings.
///
/// The hierarchy of settings is as follows:
///
/// ```ignore
/// Settings
///   SettingPage     <- The single active page displayed
///     SettingGroup
///       SettingItem
///         Label
///         SettingField (e.g., Switch, Dropdown, Input)
/// ```
#[derive(IntoElement)]
pub struct Settings {
    id: ElementId,
    pages: Vec<SettingPage>,
    /// The headings of the sidebar, each with the range of its pages.
    sections: Vec<(Range<usize>, SharedString)>,
    group_variant: GroupBoxVariant,
    size: Size,
    sidebar_width: Pixels,
    sidebar_size_range: Range<Pixels>,
    sidebar_style: StyleRefinement,
    default_selected_index: SelectIndex,
    header_style: StyleRefinement,
    state: Option<Entity<SettingsState>>,
}

impl Settings {
    /// Create a new settings with the given ID.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            pages: vec![],
            sections: vec![],
            group_variant: GroupBoxVariant::default(),
            size: Size::default(),
            sidebar_width: px(250.0),
            sidebar_size_range: px(160.0)..px(360.0),
            sidebar_style: StyleRefinement::default(),
            default_selected_index: SelectIndex::default(),
            header_style: StyleRefinement::default(),
            state: None,
        }
    }

    /// Set the width of the sidebar, default is `250px`.
    pub fn sidebar_width(mut self, width: impl Into<Pixels>) -> Self {
        self.sidebar_width = width.into();
        self
    }

    /// Set the resize range of the sidebar, default is `160px..360px`.
    pub fn sidebar_size_range(mut self, range: impl Into<Range<Pixels>>) -> Self {
        self.sidebar_size_range = range.into();
        self
    }

    /// Add a page to the settings.
    pub fn page(mut self, page: SettingPage) -> Self {
        self.pages.push(page);
        self
    }

    /// Add pages to the settings.
    pub fn pages(mut self, pages: impl IntoIterator<Item = SettingPage>) -> Self {
        self.pages.extend(pages);
        self
    }

    /// Add a section of pages, listed in the sidebar under its heading.
    ///
    /// Pages added with [`Settings::page`] are listed without a heading.
    /// A heading is hidden while the search leaves none of its pages.
    pub fn section(mut self, section: SettingSection) -> Self {
        let start = self.pages.len();
        self.pages.extend(section.pages);
        self.sections
            .push((start..self.pages.len(), section.heading));
        self
    }

    /// Set the default variant for all setting groups.
    ///
    /// All setting groups will use this variant unless overridden individually.
    pub fn with_group_variant(mut self, variant: GroupBoxVariant) -> Self {
        self.group_variant = variant;
        self
    }

    /// Set the style refinement for the sidebar.
    pub fn sidebar_style(mut self, style: &StyleRefinement) -> Self {
        self.sidebar_style = style.clone();
        self
    }

    /// Set the default index of the page to be selected.
    ///
    /// Not used with [`Settings::state`]: select the page on the state instead.
    pub fn default_selected_index(mut self, index: SelectIndex) -> Self {
        self.default_selected_index = index;
        self
    }

    /// Set the style refinement for the header.
    pub fn header_style(mut self, style: &StyleRefinement) -> Self {
        self.header_style = style.clone();
        self
    }

    /// Use a [`SettingsState`] owned by the application, to select a page,
    /// reveal an item or search from outside the settings, and to read the
    /// page on display.
    ///
    /// Without it, the settings keep their own state.
    pub fn state(mut self, state: &Entity<SettingsState>) -> Self {
        self.state = Some(state.clone());
        self
    }

    fn render_active_page(
        &self,
        state: &Entity<SettingsState>,
        filter: &SettingsFilter,
        options: &RenderOptions,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::AnyElement {
        let page_ix = state.read(cx).selected_index.page_ix;
        if let Some(page) = self.pages.get(page_ix)
            && !filter.groups[page_ix].is_empty()
        {
            return page
                .render(page_ix, &filter.groups[page_ix], state, options, window, cx)
                .into_any_element();
        }

        if filter.visible_pages().next().is_none() {
            return div()
                .size_full()
                .debug_selector(|| "settings-no-results".into())
                .child(Self::render_no_results())
                .into_any_element();
        }

        div().into_any_element()
    }

    /// Carry out a [`SettingsState::reveal_item`] request: show the page
    /// holding the item, with a search that hides it cleared, and leave the
    /// scrolling and the tint to the page.
    fn resolve_reveal(&self, state: &Entity<SettingsState>, window: &mut Window, cx: &mut App) {
        let Some(id) = state.update(cx, |state, _| state.reveal_request.take()) else {
            return;
        };
        let Some(location) = ItemLocation::find(&self.pages, &id) else {
            return;
        };

        let group = &self.pages[location.page_ix].groups[location.group_ix];
        let search_input = state.read(cx).search_input.clone();
        let query = search_input.read(cx).value();
        if !group.items[location.item_ix].is_match(&query, cx) {
            search_input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let group_ix = group.title.is_some().then_some(location.group_ix);
        state.update(cx, |state, cx| {
            state.selected_index = SelectIndex {
                page_ix: location.page_ix,
                group_ix,
            };
            state.deferred_scroll_group_ix = None;
            state.highlight(id, location, cx);
        });
        // Notifying is ignored while drawing; let observers see the new page.
        window.defer(cx, {
            let state = state.clone();
            move |_, cx| state.update(cx, |_, cx| cx.notify())
        });
    }

    fn render_no_results() -> impl IntoElement {
        Empty::new().size_full().header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .with_variant(EmptyMediaVariant::Icon)
                        .child(Icon::new(IconName::Search)),
                )
                .title(EmptyTitle::new().child(t!("Settings.no_results")))
                .description(EmptyDescription::new().child(t!("Settings.no_results_description"))),
        )
    }

    fn render_sidebar(
        &self,
        state: &Entity<SettingsState>,
        filter: &SettingsFilter,
        _: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let selected_index = state.read(cx).selected_index;
        let search_input = state.read(cx).search_input.clone();

        let page_item = |page_ix: usize| {
            let page = &self.pages[page_ix];
            let groups = &filter.groups[page_ix];
            let is_page_active = selected_index.page_ix == page_ix
                && (selected_index.group_ix.is_none() || groups.len() == 1);
            // Going to a page opens its groups; clicking the title of
            // the page on display again folds or unfolds them.
            let is_page_shown = selected_index.page_ix == page_ix;
            SidebarMenuItem::new(page.title.clone())
                .click_to_open(!is_page_shown)
                .click_to_toggle(is_page_shown)
                .when_some(page.icon.clone(), |this, icon| this.icon(icon))
                .default_open(page.default_open)
                .active(is_page_active)
                .on_click({
                    let state = state.clone();
                    move |_, _, cx| {
                        state.update(cx, |state, cx| {
                            state.set_selected_index(
                                SelectIndex {
                                    page_ix,
                                    group_ix: None,
                                },
                                cx,
                            )
                        })
                    }
                })
                .when(groups.len() > 1, |this| {
                    this.children(
                        groups
                            .iter()
                            .copied()
                            .filter(|&ix| page.groups[ix].title.is_some())
                            .map(|group_ix| {
                                let group = &page.groups[group_ix];
                                let is_active = selected_index.page_ix == page_ix
                                    && selected_index.group_ix == Some(group_ix);
                                let title = group.title.clone().unwrap_or_default();

                                SidebarMenuItem::new(title).active(is_active).on_click({
                                    let state = state.clone();
                                    move |_, _, cx| {
                                        state.update(cx, |state, cx| {
                                            state.set_selected_index(
                                                SelectIndex {
                                                    page_ix,
                                                    group_ix: Some(group_ix),
                                                },
                                                cx,
                                            )
                                        })
                                    }
                                })
                            }),
                    )
                })
        };

        Sidebar::new("settings-sidebar")
            .w(relative(1.))
            .border_0()
            .refine_style(&self.sidebar_style)
            .collapsible(false)
            .collapsed(false)
            .header(
                div()
                    .w_full()
                    .refine_style(&self.header_style)
                    // The input passes on an Escape it has no use for. Clear a
                    // non-empty query with it; otherwise let it reach an enclosing
                    // dialog or window. On Android, Escape is the back button,
                    // which never edits a field.
                    .on_action({
                        let search_input = search_input.clone();
                        move |_: &Escape, window, cx| {
                            if search_input.read(cx).value().is_empty()
                                || cfg!(target_os = "android")
                            {
                                cx.propagate();
                                return;
                            }
                            search_input.update(cx, |input, cx| input.clean(window, cx));
                        }
                    })
                    .child(Input::new(&search_input).prefix(IconName::Search)),
            )
            .children(
                self.sidebar_sections(filter)
                    .into_iter()
                    .map(|(section, pages)| {
                        let menu = SidebarMenu::new().children(pages.into_iter().map(&page_item));
                        SidebarSection {
                            heading: section.map(|ix| self.sections[ix].1.clone()),
                            menu,
                        }
                    }),
            )
    }
}

impl Settings {
    /// The visible pages, in runs that share a section of the sidebar: the
    /// index of the section, if any, and its pages.
    fn sidebar_sections(&self, filter: &SettingsFilter) -> Vec<(Option<usize>, Vec<usize>)> {
        let mut sections: Vec<(Option<usize>, Vec<usize>)> = Vec::new();
        for page_ix in filter.visible_pages() {
            let section = self
                .sections
                .iter()
                .position(|(range, _)| range.contains(&page_ix));
            match sections.last_mut() {
                Some((last, pages)) if *last == section => pages.push(page_ix),
                _ => sections.push((section, vec![page_ix])),
            }
        }
        sections
    }
}

/// A group of setting pages, listed in the sidebar under a heading.
///
/// ```ignore
/// Settings::new("app-settings")
///     .page(SettingPage::new("General"))
///     .section(SettingSection::new("Editor").page(SettingPage::new("Font")))
/// ```
pub struct SettingSection {
    heading: SharedString,
    pages: Vec<SettingPage>,
}

impl SettingSection {
    /// Create a new section with the given heading.
    pub fn new(heading: impl Into<SharedString>) -> Self {
        Self {
            heading: heading.into(),
            pages: vec![],
        }
    }

    /// Add a page to the section.
    pub fn page(mut self, page: SettingPage) -> Self {
        self.pages.push(page);
        self
    }

    /// Add pages to the section.
    pub fn pages(mut self, pages: impl IntoIterator<Item = SettingPage>) -> Self {
        self.pages.extend(pages);
        self
    }
}

/// A run of pages in the sidebar, under a heading or not.
#[derive(Clone)]
struct SidebarSection {
    heading: Option<SharedString>,
    menu: SidebarMenu,
}

impl Collapsible for SidebarSection {
    fn is_collapsed(&self) -> bool {
        self.menu.is_collapsed()
    }

    fn collapsed(mut self, collapsed: bool) -> Self {
        self.menu = self.menu.collapsed(collapsed);
        self
    }
}

impl SidebarItem for SidebarSection {
    fn render(
        self,
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let collapsed = self.menu.is_collapsed();
        match self.heading {
            Some(heading) => SidebarGroup::new(heading)
                .child(self.menu)
                .collapsed(collapsed)
                .render(id, window, cx)
                .into_any_element(),
            None => self.menu.render(id, window, cx).into_any_element(),
        }
    }
}

impl Sizable for Settings {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

/// Visible groups in each original page. Filtering never renumbers source data.
struct SettingsFilter {
    groups: Vec<Vec<usize>>,
}

impl SettingsFilter {
    fn new(pages: &[SettingPage], query: &str, cx: &App) -> Self {
        Self {
            groups: pages
                .iter()
                .map(|page| {
                    page.groups
                        .iter()
                        .enumerate()
                        .filter_map(|(ix, group)| group.is_match(query, cx).then_some(ix))
                        .collect()
                })
                .collect(),
        }
    }

    fn visible_pages(&self) -> impl Iterator<Item = usize> + '_ {
        self.groups
            .iter()
            .enumerate()
            .filter_map(|(ix, groups)| (!groups.is_empty()).then_some(ix))
    }

    fn selected_index(&self, selected: SelectIndex) -> SelectIndex {
        let page_ix = self
            .visible_pages()
            .find(|&ix| ix == selected.page_ix)
            .or_else(|| self.visible_pages().next());
        let Some(page_ix) = page_ix else {
            // Keep the selection while there are no results so clearing the query
            // can restore it. The empty filter prevents rendering a stale page.
            return selected;
        };

        SelectIndex {
            page_ix,
            group_ix: selected
                .group_ix
                .filter(|ix| page_ix == selected.page_ix && self.groups[page_ix].contains(ix)),
        }
    }
}

/// The state of a [`Settings`]: the page on display and the search.
///
/// Create one to control the settings from outside, such as opening them at
/// a page from a menu, at an item from a link, or searching them from a
/// command, and hand it to [`Settings::state`]. Its focus handle is the
/// search box's.
pub struct SettingsState {
    pub(super) selected_index: SelectIndex,
    /// If set, defer scrolling to this group index after rendering.
    pub(super) deferred_scroll_group_ix: Option<usize>,
    pub(super) search_input: Entity<InputState>,
    /// An item to reveal, looked up by the next render, which has the pages.
    pub(super) reveal_request: Option<ElementId>,
    pub(super) revealed: Option<RevealedItem>,
    _highlight_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for SettingsState {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search_input.focus_handle(cx)
    }
}

impl SettingsState {
    /// Create a state with the first page selected and an empty search.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_selected_index(SelectIndex::default(), window, cx)
    }

    fn with_selected_index(
        selected_index: SelectIndex,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("Settings.search_placeholder"))
                .default_value("")
        });
        let _subscriptions = vec![cx.subscribe(&search_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];

        Self {
            search_input,
            selected_index,
            deferred_scroll_group_ix: None,
            reveal_request: None,
            revealed: None,
            _highlight_task: None,
            _subscriptions,
        }
    }

    /// The page on display, and the group the sidebar marks in it.
    ///
    /// Indices are those of the pages and groups as added, whatever the
    /// search shows.
    pub fn selected_index(&self) -> SelectIndex {
        self.selected_index
    }

    /// Show a page, scrolled to the given group if any.
    ///
    /// While a search hides the page or the group, the first page that
    /// matches is shown, as when the selected page stops matching.
    pub fn set_selected_index(&mut self, index: SelectIndex, cx: &mut Context<Self>) {
        self.selected_index = index;
        self.deferred_scroll_group_ix = index.group_ix;
        cx.notify();
    }

    /// Show the item with the given [id](crate::setting::SettingItem::id):
    /// select its page, scroll the item into view and tint it briefly.
    ///
    /// The request is carried out when the settings next render, so it can be
    /// made as soon as the state is created. A search that hides the item is
    /// cleared. Keyboard focus stays where it is.
    ///
    /// Revealing is best effort: an id that no item has is ignored, and a
    /// later request replaces one that has not been carried out yet.
    pub fn reveal_item(&mut self, id: impl Into<ElementId>, cx: &mut Context<Self>) {
        self.reveal_request = Some(id.into());
        cx.notify();
    }

    /// Tint the item at `location`, after its page has scrolled to it: hold
    /// the tint, fade it out, then forget the item.
    fn highlight(&mut self, id: ElementId, location: ItemLocation, cx: &mut Context<Self>) {
        // Revealed again while it fades, the tint turns back from where it is.
        let highlight = self
            .revealed
            .take()
            .filter(|revealed| revealed.id == id)
            .map(|revealed| revealed.highlight)
            .unwrap_or_default();
        self.revealed = Some(RevealedItem {
            id,
            scroll_to: Some(location),
            fading: false,
            highlight,
        });

        let fade = cx.theme().motion.duration_slow;
        self._highlight_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIGHLIGHT_HOLD).await;
            _ = this.update(cx, |this, cx| {
                if let Some(revealed) = &mut this.revealed {
                    revealed.fading = true;
                    cx.notify();
                }
            });
            cx.background_executor().timer(fade).await;
            _ = this.update(cx, |this, cx| {
                this.revealed = None;
                cx.notify();
            });
        }));
    }

    /// The text of the search box: what is typed, or what
    /// [`Self::set_query`] set.
    pub fn query(&self, cx: &App) -> SharedString {
        self.search_input.read(cx).value()
    }

    /// Search the settings for the given text, as if typed in the search box.
    ///
    /// `set_value` does not emit [`InputEvent::Change`], so this notifies the
    /// state itself, and an observer follows the query however it was set.
    pub fn set_query(
        &mut self,
        query: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = query.into();
        self.search_input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        cx.notify();
    }
}

/// Options for rendering setting item.
///
/// The fields are private and reached through the methods below, so that a new
/// one can be added without breaking the item renderers. The setters take
/// `self` by value, so a nested renderer narrows a copy of its parent options:
///
/// ```ignore
/// item.render_item(&options.with_item_ix(item_ix), window, cx)
/// ```
#[derive(Clone, Copy)]
pub struct RenderOptions {
    page_ix: usize,
    group_ix: usize,
    item_ix: usize,
    size: Size,
    group_variant: GroupBoxVariant,
    layout: Axis,
    disabled: bool,
}

impl RenderOptions {
    pub fn new() -> Self {
        Self {
            page_ix: 0,
            group_ix: 0,
            item_ix: 0,
            size: Size::default(),
            group_variant: GroupBoxVariant::default(),
            layout: Axis::Horizontal,
            disabled: false,
        }
    }

    pub fn with_page_ix(mut self, page_ix: usize) -> Self {
        self.page_ix = page_ix;
        self
    }

    pub fn with_group_ix(mut self, group_ix: usize) -> Self {
        self.group_ix = group_ix;
        self
    }

    pub fn with_item_ix(mut self, item_ix: usize) -> Self {
        self.item_ix = item_ix;
        self
    }

    pub fn with_size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    pub fn with_group_variant(mut self, group_variant: GroupBoxVariant) -> Self {
        self.group_variant = group_variant;
        self
    }

    pub fn with_layout(mut self, layout: Axis) -> Self {
        self.layout = layout;
        self
    }

    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn page_ix(&self) -> usize {
        self.page_ix
    }

    pub fn group_ix(&self) -> usize {
        self.group_ix
    }

    pub fn item_ix(&self) -> usize {
        self.item_ix
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn group_variant(&self) -> GroupBoxVariant {
        self.group_variant
    }

    pub fn layout(&self) -> Axis {
        self.layout
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self::new()
    }
}

/// A page of the [`Settings`], and optionally a group in it, by the order
/// they were added in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectIndex {
    pub page_ix: usize,
    pub group_ix: Option<usize>,
}

impl RenderOnce for Settings {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = match self.state.clone() {
            Some(state) => state,
            None => window.use_keyed_state(self.id.clone(), cx, |window, cx| {
                SettingsState::with_selected_index(self.default_selected_index, window, cx)
            }),
        };

        self.resolve_reveal(&state, window, cx);

        // The placeholder is localized when the state is created, and rebuilding
        // the state would lose the selected page, so follow a runtime locale
        // change here. `set_placeholder` notifies, so only write on a change.
        let placeholder = t!("Settings.search_placeholder");
        let search_input = state.read(cx).search_input.clone();
        if search_input.read(cx).presentation().placeholder() != &*placeholder {
            search_input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }

        let query = search_input.read(cx).value();
        let filter = SettingsFilter::new(&self.pages, &query, cx);
        let previous = state.read(cx).selected_index;
        let selected = filter.selected_index(previous);
        if selected != previous {
            state.update(cx, |state, _| {
                state.selected_index = selected;
                state.deferred_scroll_group_ix = None;
            });
            // A view that read the selection earlier in this frame shows the
            // page the search moved to. Notifying is ignored while drawing.
            window.defer(cx, {
                let state = state.clone();
                move |_, cx| state.update(cx, |_, cx| cx.notify())
            });
        }
        let options = RenderOptions::new()
            .with_size(self.size)
            .with_group_variant(self.group_variant);
        let sidebar_size_range = self.sidebar_size_range.clone();
        let sidebar = self
            .render_sidebar(&state, &filter, window, cx)
            .into_any_element();

        h_resizable(self.id.clone())
            .child(
                resizable_panel()
                    .size(self.sidebar_width)
                    .size_range(sidebar_size_range)
                    .child(sidebar),
            )
            .child(
                resizable_panel().child(container_query(move |size, window, cx| {
                    let options = options.with_layout(if size.width <= STACKED_LAYOUT_MAX_WIDTH {
                        Axis::Vertical
                    } else {
                        Axis::Horizontal
                    });
                    self.render_active_page(&state, &filter, &options, window, cx)
                })),
            )
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
