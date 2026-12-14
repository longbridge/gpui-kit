use gpui::{
    AnyElement, App, ClickEvent, Context, DismissEvent, Edges, ElementId, Entity, EventEmitter,
    FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, Length, ParentElement, Render,
    RenderOnce, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window,
    deferred, div, prelude::FluentBuilder, px, rems,
};
use gpui_base::LogicalStyledExt as _;
use gpui_base::TestSupportExt as _;
use rust_i18n::t;

use crate::ThemeStyled as _;
use crate::beyond_window::ExtendBeyondWindow as _;
use crate::theme::{Theme, ThemeScope};
use crate::{
    ActiveTheme, Disableable, ElementExt as _, Icon, IconName, IndexPath, Sizable, Size,
    StyleSized, StyledExt,
    actions::Cancel,
    h_flex,
    input::{clear_button, input_style},
    list::List,
    searchable_list::{
        SearchableListChange, SearchableListDelegate, SearchableListItem, SearchableListState,
        state::menu_popup,
    },
    sizing::DROPDOWN_LIST_PADDING,
    v_flex,
};
use gpui_base::{GlobalState, Select as BaseSelect};

// MARK: Public re-exports for back-compat

/// Re-exported for backward compatibility. New code should prefer [`SearchableGroup`].
pub use crate::searchable_list::SearchableGroup as SelectGroup;
/// Re-exported for backward compatibility. New code should prefer [`SearchableListDelegate`].
pub use crate::searchable_list::SearchableListDelegate as SelectDelegate;
/// Re-exported for backward compatibility. New code should prefer [`SearchableListItem`].
pub use crate::searchable_list::SearchableListItem as SelectItem;
/// Re-exported for backward compatibility. New code should prefer [`SearchableListItemElement`].
pub use crate::searchable_list::SearchableListItemElement as SelectListItem;
/// Re-exported for backward compatibility.
pub use crate::searchable_list::SearchableVec;

#[derive(IntoElement)]
pub struct Caret {
    size: Size,
    color: Option<Hsla>,
}

impl Caret {
    /// Create a select caret sized for its trigger.
    pub fn new(size: Size) -> Self {
        Self { size, color: None }
    }

    /// Set the caret color.
    pub fn text_color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl RenderOnce for Caret {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        Icon::new(IconName::ChevronDown)
            .with_size(match self.size {
                Size::XSmall => Size::XSmall,
                Size::Small => Size::Small,
                _ => Size::Medium,
            })
            .when_some(self.color, |this, color| this.text_color(color))
    }
}

/// Events emitted by [`SelectState`].
pub enum SelectEvent<D: SearchableListDelegate + 'static>
where
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    Confirm(Option<<D::Item as SearchableListItem>::Value>),
}

// MARK: SelectOptions (builder only — applied to SearchableListState during render)

struct SelectOptions {
    style: StyleRefinement,
    size: Size,
    icon: Option<Icon>,
    cleanable: bool,
    placeholder: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    title_prefix: Option<SharedString>,
    search_placeholder: Option<SharedString>,
    highlight_matches: bool,
    menu_width: Length,
    menu_max_h: Length,
    scroll_bounce: Option<bool>,
    disabled: bool,
    appearance: bool,
    focus_ring_enabled: bool,
    theme: Option<Theme>,
}

impl Default for SelectOptions {
    fn default() -> Self {
        Self {
            style: StyleRefinement::default(),
            size: Size::default(),
            icon: None,
            cleanable: false,
            placeholder: None,
            accessibility_label: None,
            title_prefix: None,
            menu_width: Length::Auto,
            menu_max_h: rems(20.).into(),
            scroll_bounce: None,
            disabled: false,
            appearance: true,
            focus_ring_enabled: true,
            search_placeholder: None,
            highlight_matches: false,
            theme: None,
        }
    }
}

// MARK: SelectState

/// State of the [`Select`] component.
///
/// Emits [`DismissEvent`] when an open menu closes, including after a selection is confirmed.
pub struct SelectState<D: SearchableListDelegate + 'static>
where
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    pub(crate) state: SearchableListState<D>,

    // Select-specific fields
    searchable: bool,
    icon: Option<Icon>,
    title_prefix: Option<SharedString>,
    focus_ring_enabled: bool,
    /// Theme for the dropdown, when the Select was given one.
    theme: Option<Theme>,
    /// The menu just opened: reveal the committed item on its first frame.
    reveal_selected: bool,
}

/// A Select element.
#[derive(IntoElement)]
pub struct Select<D: SearchableListDelegate + 'static>
where
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    id: ElementId,
    state: Entity<SelectState<D>>,
    options: SelectOptions,
    empty: Option<Box<dyn Fn(&mut Window, &App) -> AnyElement + 'static>>,
}

impl<D> SelectState<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    /// Create a new Select state.
    pub fn new(
        delegate: D,
        selected_index: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.entity().downgrade();
        let weak_confirm = weak.clone();
        let weak_cancel = weak.clone();
        let weak_empty = weak;

        let selected_indices = selected_index.into_iter().collect::<Vec<_>>();

        let state = SearchableListState::new(
            delegate,
            selected_indices,
            // on_confirm — commit the selection
            move |selected_index, _secondary, window, cx| {
                cx.defer_in(window, {
                    let weak_confirm = weak_confirm.clone();
                    move |list_state, window, cx| {
                        let mut selection = weak_confirm
                            .upgrade()
                            .map(|e| e.read(cx).state.selection.clone())
                            .unwrap_or_default();

                        let changes = {
                            let mut changes: Vec<SearchableListChange> = selection
                                .iter()
                                .map(|(ix, _)| SearchableListChange::Deselect { index: *ix })
                                .collect();

                            if let Some(ix) = selected_index {
                                changes.push(SearchableListChange::Select { index: ix });
                            }

                            changes
                        };

                        // on_will_change is called directly — entity-handle access would
                        // re-enter the ListState lock that defer_in holds for this callback.
                        list_state
                            .delegate_mut()
                            .delegate
                            .on_will_change(&mut selection, &changes);

                        let confirmed = weak_confirm.update(cx, |this, cx| {
                            this.state.selection = selection;

                            let final_value =
                                this.state.selection.first().map(|(_, i)| i.value().clone());

                            cx.emit(SelectEvent::Confirm(final_value.clone()));
                            cx.notify();
                            this.set_open(false, cx);
                            this.focus(window, cx);

                            (this.state.selection.clone(), final_value)
                        });

                        // Clear the query through list_state directly — an entity-handle
                        // update here would re-enter the ListState lock held above.
                        // The committed index pointed into the filtered view, so resolve
                        // the confirmed value in the restored full list; otherwise the
                        // cursor and the mark would disagree on the next open.
                        if let Ok((mut new_selection, final_value)) = confirmed {
                            if !list_state.query_input.read(cx).value().is_empty() {
                                list_state.set_query("", window, cx);
                            }

                            if let Some(ix) = final_value
                                .as_ref()
                                .and_then(|value| list_state.delegate().delegate.position(value))
                            {
                                list_state.set_selected_index(Some(ix), window, cx);
                                if let Some((slot, _)) = new_selection.first_mut() {
                                    *slot = ix;
                                }
                                _ = weak_confirm.update(cx, |this, cx| {
                                    if let Some((slot, _)) = this.state.selection.first_mut() {
                                        *slot = ix;
                                    }
                                    cx.notify();
                                });
                            }

                            list_state
                                .delegate_mut()
                                .update_selection_snapshot(new_selection.clone());
                            list_state
                                .delegate_mut()
                                .delegate
                                .on_confirm(&new_selection);
                        }
                    }
                });
            },
            // on_cancel — clear the query, restore cursor to committed index, close
            move |_final_selected_index, window, cx| {
                cx.defer_in(window, {
                    let weak_cancel = weak_cancel.clone();
                    move |list_state, window, cx| {
                        let committed_ix = weak_cancel
                            .upgrade()
                            .and_then(|e| e.read(cx).state.selection.first().map(|(ix, _)| *ix));

                        if !list_state.query_input.read(cx).value().is_empty() {
                            list_state.set_query("", window, cx);
                        }
                        list_state.set_selected_index(committed_ix, window, cx);

                        _ = weak_cancel.update(cx, |this, cx| {
                            this.set_open(false, cx);
                            this.focus(window, cx);
                        });
                    }
                });
            },
            // on_render_empty
            move |window, cx| {
                if let Some(empty) = weak_empty
                    .upgrade()
                    .and_then(|e| e.read(cx).state.empty.as_ref().map(|f| f(window, cx)))
                {
                    empty
                } else {
                    h_flex()
                        .flex_row_dir(cx)
                        .justify_center()
                        .py_6()
                        .text_color(cx.theme().muted_foreground.opacity(0.6))
                        .child(Icon::new(IconName::Inbox).size(px(28.)))
                        .into_any_element()
                }
            },
            Self::on_blur,
            window,
            cx,
        );

        Self {
            state,
            searchable: false,
            icon: None,
            title_prefix: None,
            focus_ring_enabled: true,
            theme: None,
            reveal_selected: false,
        }
    }

    /// Sets whether the dropdown menu is searchable, default is `false`.
    ///
    /// When `true`, a search input appears at the top of the dropdown menu.
    pub fn searchable(mut self, searchable: bool) -> Self {
        self.searchable = searchable;
        self
    }

    /// Set the selected index for the select.
    pub fn set_selected_index(
        &mut self,
        selected_index: Option<IndexPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.list.update(cx, |list, cx| {
            list._set_selected_index(selected_index, window, cx);
        });

        let item = selected_index
            .and_then(|ix| self.state.list.read(cx).delegate().delegate.item(ix))
            .map(|i| i.clone());

        self.state.selection = match (selected_index, item) {
            (Some(ix), Some(item)) => vec![(ix, item)],
            _ => vec![],
        };
        self.state.sync_snapshot(cx);
    }

    /// Set selected value for the select.
    ///
    /// Looks up the position from the delegate and sets the selected index accordingly.
    /// Passes `None` when the value is not found.
    ///
    /// The delegate looks the value up in its matched items, so an active search query is
    /// cleared first to get an index into the full item list.
    pub fn set_selected_value(
        &mut self,
        selected_value: &<D::Item as SearchableListItem>::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.clear_query(window, cx);

        let selected_index = self
            .state
            .list
            .read(cx)
            .delegate()
            .delegate
            .position(selected_value);

        self.set_selected_index(selected_index, window, cx);
    }

    /// Replace the delegate (item data) for the select state.
    pub fn set_items(&mut self, items: D, window: &mut Window, cx: &mut Context<Self>)
    where
        D: SearchableListDelegate + 'static,
    {
        self.state.replace_items(items, window, cx);
        cx.notify();
    }

    /// Get the current selected index.
    pub fn selected_index(&self, cx: &App) -> Option<IndexPath> {
        self.state.list.read(cx).selected_index()
    }

    /// Get the current selected value.
    pub fn selected_value(&self) -> Option<&<D::Item as SearchableListItem>::Value> {
        self.state.selection.first().map(|(_, i)| i.value())
    }

    /// Focus the select trigger input.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.state.focus_handle.focus(window, cx);
    }

    fn on_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.list.read(cx).is_focused(window, cx)
            || self.state.focus_handle.is_focused(window)
        {
            return;
        }

        self.clear_query_and_restore_cursor(window, cx);
        self.set_open(false, cx);
        cx.notify();
    }

    fn toggle_menu(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();

        self.set_open(!self.state.open, cx);

        if self.state.open {
            self.state.list.focus_handle(cx).focus(window, cx);
        } else {
            self.clear_query_and_restore_cursor(window, cx);
        }

        cx.notify();
    }

    fn escape(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.open {
            cx.propagate();
            return;
        }

        cx.stop_propagation();
        self.clear_query_and_restore_cursor(window, cx);
        self.set_open(false, cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// Drop the search query and move the cursor back to the committed
    /// selection, so the next open shows every item. Call on every menu
    /// close that does not go through the confirm/cancel callbacks.
    fn clear_query_and_restore_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.clear_query(window, cx);

        let committed_ix = self.state.selection.first().map(|(ix, _)| *ix);
        self.state.list.update(cx, |list, cx| {
            if list.selected_index() != committed_ix {
                list.set_selected_index(committed_ix, window, cx);
            }
        });
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let dismissed = self.state.open && !open;
        if open && !self.state.open {
            self.reveal_selected = true;
        }
        if self.state.open && !open {
            self.state.menu_side.reset();
            // Deferred: `set_open` may run inside a list update.
            let list = self.state.list.downgrade();
            cx.defer(move |cx| {
                _ = list.update(cx, |list, _| list.reset_held_items_height());
            });
        }
        self.state.open = open;
        self.state.deferred_context = open.then(|| GlobalState::register_deferred_popover(cx));

        if dismissed {
            cx.emit(DismissEvent);
        }
        cx.notify();
    }

    fn clean(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.set_selected_index(None, window, cx);
        cx.emit(SelectEvent::Confirm(None));
    }

    fn display_title(&mut self, _: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let default_title = div().text_color(cx.theme().muted_foreground).child(
            self.state
                .placeholder
                .clone()
                .unwrap_or_else(|| t!("Select.placeholder").into()),
        );

        // The committed value, not the keyboard cursor: the popup can
        // highlight another row while searching, but the trigger still shows
        // what is selected.
        let Some((_, item)) = self.state.selection.first() else {
            return default_title;
        };

        let title = if let Some(el) = item.display_title() {
            el
        } else if let Some(prefix) = self.title_prefix.as_ref() {
            format!("{}{}", prefix, item.title()).into_any_element()
        } else {
            item.title().into_any_element()
        };

        div()
            .when(self.state.disabled, |this| {
                this.text_color(cx.theme().muted_foreground)
            })
            .child(title)
    }

    fn accessibility_value(&self) -> SharedString {
        let Some((_, item)) = self.state.selection.first() else {
            return self
                .state
                .placeholder
                .clone()
                .unwrap_or_else(|| t!("Select.placeholder").into());
        };

        if let Some(prefix) = self.title_prefix.as_ref() {
            format!("{}{}", prefix, item.title()).into()
        } else {
            item.title()
        }
    }
}

impl<D> Render for SelectState<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searchable = self.searchable;
        let is_focused = self.state.focus_handle.is_focused(window);
        let show_clean = self.state.cleanable && !self.state.selection.is_empty();
        let bounds = self.state.bounds;
        let menu_side = self.state.menu_side.clone();
        let allow_open = !(self.state.open || self.state.disabled);
        let outline_visible = self.state.open || (is_focused && !self.state.disabled);

        let (bg, fg) = input_style(self.state.disabled, cx);

        self.state.list.update(cx, |list, cx| {
            list.set_searchable(searchable, cx);
            list.delegate_mut().size = self.state.size;
            list.delegate_mut().highlight_matches = self.state.highlight_matches;
        });

        if self.reveal_selected && self.state.open {
            self.reveal_selected = false;
            // A picker opens on its current value: put the committed item in
            // view before the popup lays its list out.
            self.state.list.update(cx, |list, cx| {
                list.scroll_to_selected_item(window, cx);
            });
        }

        div().size_full().relative().child(
            div()
                .relative()
                .on_prepaint({
                    let state = cx.entity();
                    move |bounds, _, cx| state.update(cx, |r, _| r.state.bounds = bounds)
                })
                .child(
                    div()
                        .id("input")
                        .test_support()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_between()
                        .border_1()
                        .border_color(cx.theme().transparent)
                        .when(self.state.appearance, |this| {
                            this.bg(bg)
                                .text_color(fg)
                                .when(self.state.disabled, |this| this.opacity(0.5))
                                .border_color(cx.theme().input)
                                .rounded(cx.theme().radius)
                        })
                        .input_size(self.state.size)
                        .input_text_size(self.state.size)
                        .refine_style(&self.state.style)
                        .when(outline_visible && self.state.appearance, |this| {
                            this.border_1().border_color(cx.theme().ring)
                        })
                        .when(
                            outline_visible && self.state.appearance && self.focus_ring_enabled,
                            |this| this.focus_ring_style(window, cx),
                        )
                        .when(allow_open, |this| {
                            this.on_click(cx.listener(Self::toggle_menu))
                        })
                        .child(
                            h_flex()
                                .flex_row_dir(cx)
                                .id("inner")
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .id("title")
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(self.display_title(window, cx)),
                                )
                                .when(show_clean, |this| {
                                    this.child(clear_button(cx).map(|this| {
                                        if self.state.disabled {
                                            this.disabled(true)
                                        } else {
                                            this.on_click(cx.listener(Self::clean))
                                        }
                                    }))
                                })
                                .when(!show_clean, |this| {
                                    let icon = match self.icon.clone() {
                                        Some(icon) => icon
                                            .xsmall()
                                            .text_color(cx.theme().muted_foreground)
                                            .into_any_element(),
                                        None => Caret::new(self.state.size)
                                            .text_color(cx.theme().muted_foreground)
                                            .into_any_element(),
                                    };

                                    this.child(icon)
                                }),
                        ),
                )
                .when(self.state.open, |this| {
                    let popup_theme = self.theme.clone().unwrap_or_else(|| cx.theme().clone());
                    let on_mouse_down_out = cx.listener(|this, _, window, cx| {
                        this.escape(&Cancel, window, cx);
                    });
                    let popup = Theme::with(cx, popup_theme.clone(), |cx| {
                        v_flex()
                            .occlude()
                            .map(|this| match self.state.menu_width {
                                Length::Auto => this.w(bounds.size.width),
                                Length::Definite(w) => this.w(w),
                            })
                            .popover_style(cx)
                            .child(ThemeScope::new(
                                popup_theme.clone(),
                                List::new(&self.state.list)
                                    .when_some(
                                        self.state.search_placeholder.clone(),
                                        |this, placeholder| this.search_placeholder(placeholder),
                                    )
                                    .with_size(self.state.size)
                                    .max_h(menu_side.items_max_h(self.state.menu_max_h))
                                    .hold_items_height(menu_side.is_above())
                                    .when_some(self.state.scroll_bounce, |list, on| {
                                        list.scroll_bounce(on)
                                    })
                                    .paddings(Edges::all(DROPDOWN_LIST_PADDING)),
                            ))
                            .on_mouse_down_out(on_mouse_down_out)
                    });
                    this.child(
                        deferred(menu_popup(
                            &menu_side,
                            ("select-popup", cx.entity_id()),
                            bounds,
                            self.state.list.read(cx).items_height(),
                            popup,
                            cx,
                        ))
                        .with_priority(gpui_base::POPUP_PRIORITY)
                        .extend_beyond_window(cx),
                    )
                }),
        )
    }
}

impl<D> Select<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    pub fn new(state: &Entity<SelectState<D>>) -> Self {
        Self {
            id: ("select", state.entity_id()).into(),
            state: state.clone(),
            options: SelectOptions::default(),
            empty: None,
        }
    }

    /// Sets an explicit identity for the select root.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Draw the dropdown and its rows with `theme` instead of the global
    /// theme.
    pub fn theme(mut self, theme: Theme) -> Self {
        self.options.theme = Some(theme);
        self
    }

    /// Set the width of the dropdown menu, default: `Length::Auto`.
    pub fn menu_width(mut self, width: impl Into<Length>) -> Self {
        self.options.menu_width = width.into();
        self
    }

    /// Set the max height of the dropdown menu, default: 20rem.
    pub fn menu_max_h(mut self, max_h: impl Into<Length>) -> Self {
        self.options.menu_max_h = max_h.into();
        self
    }

    /// Set the placeholder shown when no value is selected.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.options.placeholder = Some(placeholder.into());
        self
    }

    /// Set the name a screen reader announces for the select.
    ///
    /// The placeholder and selected value are not used as the accessible name,
    /// because they describe the current value rather than the control itself.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.options.accessibility_label = Some(label.into());
        self
    }

    /// Override the trailing icon, replacing the default chevron.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.options.icon = Some(icon.into());
        self
    }

    /// Set a label prefix shown before the selected title in the trigger.
    ///
    /// e.g. `title_prefix("Country: ")` → "Country: United States"
    pub fn title_prefix(mut self, prefix: impl Into<SharedString>) -> Self {
        self.options.title_prefix = Some(prefix.into());
        self
    }

    /// Show a clear button when a value is selected.
    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.options.cleanable = cleanable;
        self
    }

    /// Highlight the part of each row that matches the search query, default is `false`.
    ///
    /// Rows render with [`SearchableListItem::render_highlighted`]; the default
    /// highlights the matched text of `title()` in the theme's
    /// `list_highlight_foreground` color.
    pub fn highlight_matches(mut self, highlight: bool) -> Self {
        self.options.highlight_matches = highlight;
        self
    }

    /// Set the placeholder text for the search input.
    pub fn search_placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.options.search_placeholder = Some(placeholder.into());
        self
    }

    /// Bounce the dropdown list at its vertical boundaries. On by default on iOS,
    /// Android and macOS, off elsewhere; reduced motion disables displacement.
    pub fn scroll_bounce(mut self, enabled: bool) -> Self {
        self.options.scroll_bounce = Some(enabled);
        self
    }

    /// Set the disabled state.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.options.disabled = disabled;
        self
    }

    /// Set a custom closure that renders the empty-state element.
    pub fn empty<E: IntoElement + 'static>(
        mut self,
        builder: impl Fn(&mut Window, &App) -> E + 'static,
    ) -> Self {
        self.empty = Some(Box::new(move |window, cx| {
            builder(window, cx).into_any_element()
        }));
        self
    }

    /// Control whether the trigger shows a border and background (`true` by default).
    pub fn appearance(mut self, appearance: bool) -> Self {
        self.options.appearance = appearance;
        self
    }
}

impl<D> Sizable for Select<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.options.size = size.into();
        self
    }
}

impl<D> crate::FocusableExt for Select<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.options.focus_ring_enabled = enabled;
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.options.focus_ring_enabled
    }
}

impl<D> EventEmitter<SelectEvent<D>> for SelectState<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
}

impl<D> EventEmitter<DismissEvent> for SelectState<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
}

impl<D> Focusable for SelectState<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.state.open {
            self.state.list.focus_handle(cx)
        } else {
            self.state.focus_handle.clone()
        }
    }
}

impl<D> Styled for Select<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.options.style
    }
}

impl<D> RenderOnce for Select<D>
where
    D: SearchableListDelegate + 'static,
    <D::Item as SearchableListItem>::Value: PartialEq + Clone,
{
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let disabled = self.options.disabled;
        let accessibility_label = self.options.accessibility_label.clone();
        let focus_handle = self.state.read(cx).state.focus_handle.clone();
        let empty = self.empty;
        let opts = self.options;

        self.state.update(cx, |this, _| {
            this.state.style = opts.style;
            this.state.size = opts.size;
            this.state.cleanable = opts.cleanable;
            this.state.placeholder = opts.placeholder;
            this.state.search_placeholder = opts.search_placeholder;
            this.state.highlight_matches = opts.highlight_matches;
            this.state.menu_width = opts.menu_width;
            this.state.menu_max_h = opts.menu_max_h;
            this.state.scroll_bounce = opts.scroll_bounce;
            this.state.disabled = opts.disabled;
            this.state.appearance = opts.appearance;
            this.focus_ring_enabled = opts.focus_ring_enabled;
            this.theme = opts.theme;
            this.icon = opts.icon;
            this.title_prefix = opts.title_prefix;

            if let Some(empty) = empty {
                this.state.empty = Some(empty);
            }
        });

        let is_open = self.state.read(cx).state.open;
        let accessibility_value = self.state.read(cx).accessibility_value();
        let content_focus_handle = self.state.read(cx).state.list.focus_handle(cx);
        let open_state = self.state.clone();

        BaseSelect::new(self.id)
            .open(is_open)
            .disabled(disabled)
            .when_some(accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .focus_handle(&focus_handle)
            .content_focus_handle(&content_focus_handle)
            .accessibility_value(accessibility_value)
            .on_open_change(move |open, window, cx| {
                open_state.update(cx, |state, cx| {
                    if !open {
                        state.clear_query_and_restore_cursor(window, cx);
                    }
                    state.set_open(open, cx);
                });
            })
            .size_full()
            .child(self.state)
    }
}

// MARK: Tests

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{
        AppContext as _, Hsla, IntoElement, ParentElement as _, RenderOnce as _, SharedString,
        Styled as _, TestAppContext,
    };

    use crate::{
        ActiveTheme as _, IndexPath, Theme,
        searchable_list::{SearchableListDelegate as _, SearchableListItem, SearchableVec},
        select::{Select, SelectGroup, SelectState},
    };

    /// An item that records the theme its row is rendered with.
    #[derive(Clone)]
    struct ThemeProbeItem {
        title: SharedString,
        seen: Rc<RefCell<Vec<Hsla>>>,
    }

    impl SearchableListItem for ThemeProbeItem {
        type Value = SharedString;

        fn title(&self) -> SharedString {
            self.title.clone()
        }

        fn value(&self) -> &Self::Value {
            &self.title
        }

        fn render(&self, _: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
            self.seen.borrow_mut().push(cx.theme().background);
            gpui::div().child(self.title.clone())
        }
    }

    struct ThemeProbe {
        state: gpui::Entity<SelectState<SearchableVec<ThemeProbeItem>>>,
        theme: Theme,
    }

    impl gpui::Render for ThemeProbe {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
                .w(gpui::px(300.))
                .child(Select::new(&self.state).theme(self.theme.clone()))
        }
    }

    /// The dropdown is drawn in a deferred popup, so its rows are built after
    /// the Select's own render pass. They must still see the Select's theme.
    #[gpui::test]
    fn the_dropdown_rows_use_the_theme_given_to_the_select(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut theme = cx.theme().clone();
            theme.colors.background = gpui::red();
            ThemeProbe {
                state: cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(vec![ThemeProbeItem {
                            title: "One".into(),
                            seen: seen.clone(),
                        }]),
                        None,
                        window,
                        cx,
                    )
                }),
                theme,
            }
        });
        let expected = view.read_with(cx, |view, _| view.theme.colors.background);
        let state = view.read_with(cx, |view, _| view.state.clone());
        state.update(cx, |state, cx| state.set_open(true, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let seen = seen.borrow();
        assert!(!seen.is_empty(), "the dropdown drew no rows");
        assert!(
            seen.iter().all(|background| *background == expected),
            "the dropdown rows did not use the Select theme: {seen:?}",
        );
    }

    struct MenuSideProbe {
        state: gpui::Entity<SelectState<SearchableVec<String>>>,
        top: gpui::Pixels,
    }

    impl gpui::Render for MenuSideProbe {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};

            gpui::div()
                .pt(self.top)
                .child(Select::new(&self.state).w(gpui::px(200.)))
        }
    }

    #[gpui::test]
    fn the_menu_side_is_recorded_on_open_and_reset_on_close(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for at_bottom in [false, true] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let items = (0..30).map(|ix| format!("Item {ix}")).collect::<Vec<_>>();
                MenuSideProbe {
                    state: cx.new(|cx| {
                        SelectState::new(SearchableVec::new(items), None, window, cx)
                            .searchable(true)
                    }),
                    top: gpui::px(if at_bottom { 1000. } else { 0. }),
                }
            });
            let state = view.read_with(cx, |view, _| view.state.clone());
            cx.update(|window, cx| window.draw(cx).clear(cx));

            state.update(cx, |state, cx| state.set_open(true, cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(
                state.read_with(cx, |state, _| state.state.menu_side.is_above()),
                at_bottom,
                "the menu opens above a trigger at the bottom of the window",
            );

            state.update(cx, |state, cx| state.set_open(false, cx));
            assert!(
                !state.read_with(cx, |state, _| state.state.menu_side.is_above()),
                "closing forgets the side",
            );
        }
    }

    /// A list that fits on neither side of its trigger is shortened to the
    /// room on the side with more of it, and stays there instead of being
    /// pushed over the trigger: the window's with the default backend, the
    /// room beyond it with GPUI Fast (a 500px tall screen with the window
    /// 100px down it).
    #[gpui::test]
    fn a_list_without_room_on_either_side_is_shortened_beside_its_trigger(cx: &mut TestAppContext) {
        assert_list_is_shortened_beside_its_trigger(true, cx);
    }

    /// With popups kept in their windows, the room beyond the window is not
    /// the list's even where the platform could show it there.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn a_list_kept_in_its_window_is_shortened_to_the_window(cx: &mut TestAppContext) {
        assert_list_is_shortened_beside_its_trigger(false, cx);
    }

    fn assert_list_is_shortened_beside_its_trigger(beyond_window: bool, cx: &mut TestAppContext) {
        use gpui::{Bounds, WindowBounds, WindowOptions, point, px, size};

        cx.update(crate::init);
        cx.update(|cx| gpui_base::set_popups_beyond_window(beyond_window, cx));
        let select_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(600.), px(300.)),
                    ))),
                    ..Default::default()
                },
                {
                    let select_slot = select_slot.clone();
                    move |window, cx| {
                        let items = (0..40).map(|ix| format!("Item {ix}")).collect::<Vec<_>>();
                        let state = cx.new(|cx| {
                            SelectState::new(SearchableVec::new(items), None, window, cx)
                                .searchable(true)
                        });
                        *select_slot.borrow_mut() = Some(state.clone());
                        cx.new(|_| MenuSideProbe {
                            state,
                            top: px(130.),
                        })
                    }
                },
            )
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let select = select_slot.take();
        let state = select.unwrap();
        let cx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let bottom_limit = if cfg!(feature = "gpui-fast") {
            #[cfg(feature = "gpui-fast")]
            cx.update(|window, _| {
                window.simulate_popup_room(Some(Bounds::new(
                    point(px(-200.), px(-100.)),
                    size(px(1200.), px(500.)),
                )))
            });
            px(if beyond_window { 400. - 8. } else { 300. - 8. })
        } else {
            px(300. - 8.)
        };
        cx.update(|window, cx| window.draw(cx).clear(cx));

        state.update(cx, |state, cx| state.set_open(true, cx));
        for _ in 0..3 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
        }

        let (trigger, placed) = state.read_with(cx, |state, _| {
            (state.state.bounds, state.state.menu_side.placed())
        });
        let placed = placed.expect("the list is shown");
        assert!(
            placed.top() >= trigger.bottom() + px(5.),
            "below {trigger:?}: {placed:?}"
        );
        assert!(placed.bottom() <= bottom_limit + px(1.), "{placed:?}");
        assert!(
            placed.bottom() >= bottom_limit - px(1.),
            "it takes the room: {placed:?}"
        );
    }

    /// A picker opens on its current value: the menu shows the selected
    /// item, not the top of the list.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn opening_the_menu_reveals_the_selected_item(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let items = (0..40).map(|ix| format!("Item {ix}")).collect::<Vec<_>>();
            MenuSideProbe {
                state: cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(items),
                        Some(IndexPath::new(30)),
                        window,
                        cx,
                    )
                }),
                top: gpui::px(0.),
            }
        });
        let state = view.read_with(cx, |view, _| view.state.clone());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| state.focus(window, cx));
        });

        // Down opens the menu the way the keyboard does.
        cx.simulate_keystrokes("down");
        for _ in 0..3 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
        }

        let visible = cx.update(|window, _| {
            gpui_base::test_support::snapshots(window)
                .into_iter()
                .filter(|row| row.role() == Some(gpui::Role::ListItem) && row.visible())
                .filter_map(|row| row.label().map(str::to_owned))
                .collect::<Vec<_>>()
        });
        assert!(
            visible.iter().any(|title| title == "Item 30"),
            "the selected item should be in view when the menu opens, but only {visible:?} is",
        );
    }

    #[cfg(not(feature = "gpui-fast"))]
    type PaintProbe = std::rc::Rc<
        std::cell::RefCell<Vec<(gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>)>>,
    >;

    #[cfg(not(feature = "gpui-fast"))]
    #[derive(Clone)]
    struct PaintedItem {
        title: gpui::SharedString,
        probe: PaintProbe,
    }

    #[cfg(not(feature = "gpui-fast"))]
    impl crate::searchable_list::SearchableListItem for PaintedItem {
        type Value = gpui::SharedString;

        fn title(&self) -> gpui::SharedString {
            self.title.clone()
        }

        fn render(&self, _: &mut gpui::Window, _: &mut gpui::App) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};

            use crate::ElementExt as _;

            let probe = self.probe.clone();
            gpui::div()
                .w_full()
                .h(gpui::px(24.))
                .bg(gpui::red())
                .on_prepaint(move |bounds, window, _| {
                    probe
                        .borrow_mut()
                        .push((bounds, window.content_mask().bounds));
                })
                .child(self.title.clone())
        }

        fn value(&self) -> &Self::Value {
            &self.title
        }
    }

    #[cfg(not(feature = "gpui-fast"))]
    struct PaintedSelect {
        state: gpui::Entity<SelectState<SearchableVec<PaintedItem>>>,
        at_bottom: bool,
    }

    #[cfg(not(feature = "gpui-fast"))]
    impl gpui::Render for PaintedSelect {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _, prelude::FluentBuilder as _};

            gpui::div()
                .when(self.at_bottom, |this| this.pt(gpui::px(1000.)))
                .child(
                    Select::new(&self.state)
                        .w(gpui::px(200.))
                        .menu_max_h(gpui::px(160.)),
                )
        }
    }

    #[cfg(not(feature = "gpui-fast"))]
    #[gpui::test]
    fn the_popup_clips_the_virtual_list_overdraw(cx: &mut TestAppContext) {
        use std::{cell::RefCell, rc::Rc};

        cx.update(crate::init);
        for (searchable, at_bottom) in [(false, false), (true, false), (false, true), (true, true)]
        {
            let probe = Rc::new(RefCell::new(Vec::new()));
            let (view, cx) = cx.add_window_view(|window, cx| {
                let items = (0..30)
                    .map(|ix| PaintedItem {
                        title: format!("Item {ix}").into(),
                        probe: probe.clone(),
                    })
                    .collect::<Vec<_>>();
                PaintedSelect {
                    state: cx.new(|cx| {
                        SelectState::new(SearchableVec::new(items), None, window, cx)
                            .searchable(searchable)
                    }),
                    at_bottom,
                }
            });
            let state = view.read_with(cx, |view, _| view.state.clone());
            cx.update(|window, cx| window.draw(cx).clear(cx));

            state.update(cx, |state, cx| state.set_open(true, cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(151));
            probe.borrow_mut().clear();
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let (painted, scale) = cx.update(|window, _| {
                let red = gpui::Background::from(gpui::red());
                let painted = window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| quad.background == red)
                    .map(|quad| quad.bounds)
                    .collect::<Vec<_>>();
                (painted, window.scale_factor())
            });
            let rows = probe.borrow();
            let lowest = rows
                .iter()
                .reduce(|lowest, row| {
                    if row.0.origin.y > lowest.0.origin.y {
                        row
                    } else {
                        lowest
                    }
                })
                .unwrap_or_else(|| {
                    panic!(
                        "searchable={searchable}, at_bottom={at_bottom}: no item rows prepainted"
                    )
                });
            assert!(
                lowest.0.top() >= lowest.1.bottom(),
                "searchable={searchable}, at_bottom={at_bottom}: the lowest row should be overdraw below the popup, bounds={:?}, mask={:?}",
                lowest.0,
                lowest.1,
            );
            let menu_bottom = gpui::ScaledPixels::from(f32::from(lowest.1.bottom()) * scale);
            assert!(
                !painted.is_empty(),
                "the visible rows painted their backgrounds"
            );
            for bounds in painted {
                assert!(
                    bounds.bottom() <= menu_bottom,
                    "searchable={searchable}, at_bottom={at_bottom}: row {bounds:?} paints below menu bottom {menu_bottom:?}",
                );
            }
        }
    }

    #[gpui::test]
    fn an_explicit_accessibility_label_does_not_replace_the_placeholder(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let items = SearchableVec::new(vec!["Rust", "Go", "C++"]);
            let state = cx.new(|cx| SelectState::new(items, None, window, cx));

            let plain = Select::new(&state).placeholder("Choose a language");
            assert_eq!(plain.options.accessibility_label, None);
            assert_eq!(
                plain.options.placeholder.as_deref(),
                Some("Choose a language")
            );

            let named = Select::new(&state)
                .placeholder("Choose a language")
                .accessibility_label("Programming language");
            assert_eq!(
                named.options.accessibility_label.as_deref(),
                Some("Programming language")
            );
            assert_eq!(
                named.options.placeholder.as_deref(),
                Some("Choose a language"),
                "an accessible name must not change what is drawn"
            );
        });
    }

    #[cfg(feature = "test-support")]
    #[derive(Clone)]
    struct StarredItem(gpui::SharedString);

    #[cfg(feature = "test-support")]
    impl crate::searchable_list::SearchableListItem for StarredItem {
        type Value = gpui::SharedString;

        fn title(&self) -> gpui::SharedString {
            self.0.clone()
        }

        fn render(&self, _: &mut gpui::Window, _: &mut gpui::App) -> impl gpui::IntoElement {
            use gpui::ParentElement as _;

            crate::h_flex().child("★").child(self.0.clone())
        }

        fn value(&self) -> &Self::Value {
            &self.0
        }
    }

    #[cfg(feature = "test-support")]
    struct StarredSelect {
        state: gpui::Entity<SelectState<SearchableVec<StarredItem>>>,
    }

    #[cfg(feature = "test-support")]
    impl gpui::Render for StarredSelect {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};

            gpui::div().child(Select::new(&self.state).w(gpui::px(200.)))
        }
    }

    /// Rows with custom content are still named after their titles, on the
    /// node that carries the list item role.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn the_popup_rows_are_named_after_their_titles(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let items = ["Rust", "Go", "C++"]
                .into_iter()
                .map(|title| StarredItem(title.into()))
                .collect::<Vec<_>>();
            StarredSelect {
                state: cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(items),
                        Some(IndexPath::new(1)),
                        window,
                        cx,
                    )
                }),
            }
        });
        let state = view.read_with(cx, |view, _| view.state.clone());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        state.update(cx, |state, cx| state.set_open(true, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let mut rows = cx.update(|window, _| {
            gpui_base::test_support::snapshots(window)
                .into_iter()
                .filter(|row| row.role() == Some(gpui::Role::ListItem))
                .collect::<Vec<_>>()
        });
        rows.sort_by_key(|row| row.bounds().top());
        let rows = rows
            .iter()
            .map(|row| (row.label(), row.selected() == Some(true)))
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                (Some("Rust"), false),
                (Some("Go"), true),
                (Some("C++"), false)
            ]
        );
    }

    #[gpui::test]
    fn test_select_initial_selection_seeds_cursor(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let items = SearchableVec::new(vec!["Rust", "Go", "C++"]);
            let state = cx.new(|cx| SelectState::new(items, Some(IndexPath::new(1)), window, cx));

            assert_eq!(
                state.read(cx).selected_index(cx),
                Some(IndexPath::new(1)),
                "initial cursor should be seeded on ListState so keyboard navigation starts from it",
            );
            assert_eq!(state.read(cx).selected_value(), Some(&"Go"));
        });
    }

    #[gpui::test]
    fn test_select_initial_grouped_selection_seeds_cursor(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let mut groups: SearchableVec<SelectGroup<&'static str>> = SearchableVec::new(vec![]);
            groups.push(SelectGroup::new("A").items(["Apple", "Avocado"]));
            groups.push(SelectGroup::new("B").items(["Banana", "Blueberry", "Blackberry"]));

            let initial = IndexPath::new(1).section(1);
            let state = cx.new(|cx| SelectState::new(groups, Some(initial), window, cx));

            assert_eq!(state.read(cx).selected_index(cx), Some(initial));
            assert_eq!(state.read(cx).selected_value(), Some(&"Blueberry"));
        });
    }

    #[gpui::test]
    fn test_select_set_selected_value_clears_search_query(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let items = SearchableVec::new(vec!["Rust", "Go", "C++"]);
            let state = cx.new(|cx| SelectState::new(items, None, window, cx).searchable(true));
            let list = state.read(cx).state.list.clone();

            list.update(cx, |list, cx| list.set_query("Rust", window, cx));
            assert_eq!(list.read(cx).delegate().delegate.items_count(0), 1);

            state.update(cx, |state, cx| {
                state.set_selected_value(&"Go", window, cx);
            });

            assert_eq!(state.read(cx).selected_value(), Some(&"Go"));
            assert_eq!(state.read(cx).selected_index(cx), Some(IndexPath::new(1)));
            assert_eq!(list.read(cx).query_input.read(cx).value(), "");
        });
    }

    #[gpui::test]
    fn test_select_set_selected_value_clears_grouped_search_query(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let mut groups: SearchableVec<SelectGroup<&'static str>> = SearchableVec::new(vec![]);
            groups.push(SelectGroup::new("A").items(["Apple", "Avocado"]));
            groups.push(SelectGroup::new("B").items(["Banana", "Blueberry"]));

            let state = cx.new(|cx| SelectState::new(groups, None, window, cx).searchable(true));
            let list = state.read(cx).state.list.clone();

            list.update(cx, |list, cx| list.set_query("Blue", window, cx));
            state.update(cx, |state, cx| {
                state.set_selected_value(&"Banana", window, cx);
            });

            assert_eq!(state.read(cx).selected_value(), Some(&"Banana"));
            assert_eq!(
                state.read(cx).selected_index(cx),
                Some(IndexPath::new(0).section(1)),
            );
        });
    }

    #[gpui::test]
    fn test_select_accessibility_value_tracks_placeholder_and_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            let items = SearchableVec::new(vec!["Rust", "Go"]);
            let state = cx.new(|cx| SelectState::new(items, None, window, cx).searchable(true));

            _ = Select::new(&state)
                .placeholder("Choose a language")
                .accessibility_label("Programming language")
                .render(window, cx);
            assert_eq!(state.read(cx).accessibility_value(), "Choose a language");

            state.update(cx, |state, cx| {
                state.set_selected_value(&"Rust", window, cx);
            });
            assert_eq!(state.read(cx).accessibility_value(), "Rust");

            let list = state.read(cx).state.list.clone();
            list.update(cx, |list, cx| list.set_query("Go", window, cx));
            assert_eq!(list.read(cx).delegate().delegate.items_count(0), 1);
            // Filtering changes the available rows, not the committed value.
            assert_eq!(state.read(cx).accessibility_value(), "Rust");

            _ = Select::new(&state)
                .placeholder("Choose a language")
                .title_prefix("Language: ")
                .render(window, cx);
            assert_eq!(state.read(cx).accessibility_value(), "Language: Rust");

            state.update(cx, |state, cx| state.set_selected_index(None, window, cx));
            assert_eq!(state.read(cx).accessibility_value(), "Choose a language");

            _ = Select::new(&state).render(window, cx);
            assert_eq!(
                state.read(cx).accessibility_value(),
                rust_i18n::t!("Select.placeholder").to_string(),
            );
        });
    }

    #[gpui::test]
    fn replacing_items_reconciles_the_cursor_and_selection(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let state = cx.new(|cx| {
                SelectState::new(
                    vec!["main", "topic", "release"],
                    Some(IndexPath::new(0)),
                    window,
                    cx,
                )
            });
            let list = state.read(cx).state.list.clone();
            list.update(cx, |list, cx| {
                list.set_selected_index(Some(IndexPath::new(1)), window, cx)
            });
            state.update(cx, |state, cx| {
                state.set_items(vec!["release", "main", "topic"], window, cx)
            });
            assert_eq!(state.read(cx).selected_index(cx), Some(IndexPath::new(2)));
            assert_eq!(state.read(cx).selected_value(), Some(&"main"));
            assert_eq!(state.read(cx).state.selection[0].0, IndexPath::new(1));
            assert_eq!(
                list.read(cx).delegate().selection_snapshot[0].0,
                IndexPath::new(1)
            );
            state.update(cx, |state, cx| {
                state.set_items(vec!["main", "replacement"], window, cx)
            });
            assert_eq!(state.read(cx).selected_index(cx), None);
            assert_eq!(state.read(cx).selected_value(), Some(&"main"));

            // A selected value the new items no longer have is dropped.
            state.update(cx, |state, cx| {
                state.set_items(vec!["replacement", "other"], window, cx)
            });
            assert_eq!(state.read(cx).selected_value(), None);
            assert!(state.read(cx).state.selection.is_empty());
            assert!(list.read(cx).delegate().selection_snapshot.is_empty());
        });
    }

    #[derive(Clone)]
    struct RemoteChoice {
        value: &'static str,
        title: &'static str,
        unavailable: bool,
    }

    impl super::SelectItem for RemoteChoice {
        type Value = &'static str;
        fn value(&self) -> &&'static str {
            &self.value
        }
        fn title(&self) -> gpui::SharedString {
            self.title.into()
        }
        fn disabled(&self) -> bool {
            self.unavailable
        }
    }

    #[gpui::test]
    fn disabled_items_cannot_be_confirmed(cx: &mut TestAppContext) {
        use crate::list::ListDelegate as _;
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        for unavailable in [true, false] {
            let state = cx.update(|window, cx| {
                let state = cx.new(|cx| {
                    SelectState::new(
                        vec![RemoteChoice {
                            value: "main",
                            title: "Main",
                            unavailable,
                        }],
                        Some(IndexPath::new(0)),
                        window,
                        cx,
                    )
                });
                state.update(cx, |state, cx| state.set_open(true, cx));
                let list = state.read(cx).state.list.clone();
                list.update(cx, |list, cx| {
                    list.delegate_mut().confirm(false, window, cx)
                });
                state
            });
            cx.run_until_parked();
            cx.update(|_, cx| assert_eq!(state.read(cx).state.open, unavailable));
        }
    }

    /// A page holding a select under retained views.
    #[cfg(feature = "gpui-fast")]
    mod retained {
        use std::{cell::Cell, rc::Rc};

        use gpui::{
            AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
            TestAppContext, Window, div, px,
        };

        use crate::{
            searchable_list::SearchableVec,
            select::{Select, SelectState},
        };

        /// A page that shows a select and what it selected, counting its
        /// renders.
        struct Page {
            state: Entity<SelectState<SearchableVec<&'static str>>>,
            renders: Rc<Cell<usize>>,
        }

        impl Render for Page {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let selected = self.state.read(cx).selected_index(cx);
                div()
                    .w(px(240.))
                    .child(Select::new(&self.state))
                    .child(format!("{selected:?}"))
            }
        }

        /// Drawing a select again changes nothing in it: the page around it,
        /// which reads its selection, is not built again for it.
        #[gpui::test]
        fn drawing_a_select_again_leaves_the_page_around_it_retained(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let renders = Rc::new(Cell::new(0));
            let (_, cx) = cx.add_window_view({
                let renders = renders.clone();
                move |window, cx| {
                    let items = SearchableVec::new(vec!["Rust", "Go", "C++"]);
                    Page {
                        state: cx.new(|cx| SelectState::new(items, None, window, cx)),
                        renders,
                    }
                }
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let rendered = renders.get();
            for _ in 0..3 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
            assert_eq!(renders.get(), rendered, "the page was built again");
        }
    }

    #[derive(Clone)]
    struct RecordedChoice(&'static str);

    impl crate::searchable_list::SearchableListItem for RecordedChoice {
        type Value = &'static str;

        fn title(&self) -> gpui::SharedString {
            self.0.into()
        }

        fn display_title(&self) -> Option<gpui::AnyElement> {
            use gpui::IntoElement as _;
            use gpui_base::TestTextExt as _;

            Some(gpui::div().test_text(self.0).into_any_element())
        }

        fn value(&self) -> &Self::Value {
            &self.0
        }
    }

    struct RecordedSelect {
        state: gpui::Entity<SelectState<SearchableVec<RecordedChoice>>>,
    }

    impl gpui::Render for RecordedSelect {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};

            gpui::div()
                .w(gpui::px(240.))
                .child(Select::new(&self.state).cleanable(true))
        }
    }

    /// The trigger is the control's value, not a preview of the row the
    /// keyboard is on: searching (or a search with no match) leaves it on
    /// the committed item, and keeps its clear button.
    #[gpui::test]
    fn the_trigger_stays_on_the_committed_value_while_searching(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| RecordedSelect {
            state: cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(vec![
                        RecordedChoice("A"),
                        RecordedChoice("B"),
                        RecordedChoice("C"),
                    ]),
                    Some(IndexPath::new(1)),
                    window,
                    cx,
                )
                .searchable(true)
            }),
        });
        let state = view.read_with(cx, |view, _| view.state.clone());
        let list = state.read_with(cx, |state, _| state.state.list.clone());

        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                gpui_base::test_support::begin_frame(window);
                window.draw(cx).clear(cx);
            });
            cx.update(|window, _| {
                let texts = gpui_base::test_support::texts(window)
                    .into_iter()
                    .map(|text| text.text().to_string())
                    .collect::<Vec<_>>();
                let clear = gpui_base::test_support::snapshots(window)
                    .into_iter()
                    .any(|node| node.label() == Some("Clear"));
                (texts, clear)
            })
        };

        let (texts, clear) = draw(cx);
        assert_eq!(texts, ["B"]);
        assert!(clear, "a selected value shows its clear button");

        state.update(cx, |state, cx| state.set_open(true, cx));

        cx.update(|window, cx| {
            list.update(cx, |list, cx| list.set_query("A", window, cx));
        });
        let (texts, clear) = draw(cx);
        assert!(
            !texts.is_empty() && texts.iter().all(|text| text == "B"),
            "the trigger keeps the committed value while another row is highlighted: {texts:?}",
        );
        assert!(clear);

        cx.update(|window, cx| {
            list.update(cx, |list, cx| list.set_query("zzz", window, cx));
        });
        let (texts, clear) = draw(cx);
        assert!(
            !texts.is_empty() && texts.iter().all(|text| text == "B"),
            "the trigger keeps the committed value when nothing matches: {texts:?}",
        );
        assert!(
            clear,
            "the clear button stays while a value is selected, even with no matches",
        );
    }

    /// The virtual list prepares at most one row of overdraw past the
    /// viewport. When the viewport ends exactly on a row boundary the row at
    /// the boundary is already outside, so it is the overdraw, not a crossing
    /// row that earns another one.
    #[gpui::test]
    fn the_virtual_list_prepares_at_most_one_overdraw_row(cx: &mut TestAppContext) {
        use std::{cell::RefCell, rc::Rc};

        use gpui::{ParentElement as _, Styled as _};

        struct Rows {
            ranges: Rc<RefCell<Vec<std::ops::Range<usize>>>>,
        }

        impl gpui::Render for Rows {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let ranges = self.ranges.clone();
                gpui::div()
                    .w(gpui::px(100.))
                    .h(gpui::px(60.))
                    .child(crate::v_virtual_list(
                        cx.entity(),
                        "overdraw-rows",
                        Rc::new(vec![gpui::size(gpui::px(100.), gpui::px(20.)); 20]),
                        move |_, visible_range, _, _| {
                            ranges.borrow_mut().push(visible_range.clone());
                            visible_range
                                .map(|_| gpui::div().w_full().h(gpui::px(20.)))
                                .collect::<Vec<_>>()
                        },
                    ))
            }
        }

        let ranges = Rc::new(RefCell::new(Vec::new()));
        let view_ranges = ranges.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Rows {
            ranges: view_ranges,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let range = ranges.borrow().last().cloned().expect("the list rendered");
        // A 60px viewport of 20px rows shows three rows; only one more row may
        // be prepared past its end.
        assert!(
            range.len() <= 4,
            "prepared {range:?} for a viewport of three rows"
        );
    }
}
