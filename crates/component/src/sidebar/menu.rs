use crate::{
    ActiveTheme as _, Collapsible, Disableable as _, Icon, IconName, Placement, Sizable as _,
    StyledExt,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{ContextMenuExt, PopupMenu},
    sidebar::SidebarItem,
    styled::ThemeStyled as _,
    tooltip::{ManagedTooltipExt as _, Tooltip},
    v_flex,
};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, ElementId, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, KeyboardButton, KeyboardClickEvent, ListState, ParentElement as _,
    Pixels, Role, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Window,
    div, percentage, prelude::FluentBuilder,
};
use gpui_base::{A11yDisabledExt as _, LogicalStyledExt as _, TestSupportExt as _};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};

type ItemClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

struct MenuFocus {
    handle: FocusHandle,
    item: Option<ElementId>,
    revealed_item: RefCell<Option<ElementId>>,
}

struct MenuRow {
    id: ElementId,
    parent: Option<usize>,
    active: bool,
    disabled: bool,
    expanded: bool,
    collapsed: bool,
    submenu: Option<Entity<bool>>,
    bounds: Cell<Bounds<Pixels>>,
    click_to_open: bool,
    click_to_toggle: bool,
    handler: ItemClick,
}

impl MenuRow {
    fn activate(&self, event: &ClickEvent, window: &mut Window, cx: &mut App) {
        if let Some(submenu) = &self.submenu {
            if self.click_to_open {
                set_submenu_open(submenu, true, cx);
            } else if self.click_to_toggle {
                set_submenu_open(submenu, !*submenu.read(cx), cx);
            }
        }
        (self.handler)(event, window, cx);
    }
}

fn set_submenu_open(submenu: &Entity<bool>, open: bool, cx: &mut App) {
    submenu.update(cx, |expanded, cx| {
        if *expanded != open {
            *expanded = open;
            cx.notify();
        }
    });
}

fn remember_item(focus: &Entity<MenuFocus>, id: &ElementId, cx: &mut App) {
    if focus.read(cx).item.as_ref() != Some(id) {
        focus.update(cx, |focus, cx| {
            focus.item = Some(id.clone());
            focus.revealed_item.get_mut().take();
            cx.notify();
        });
    }
}

/// The menus of one [`super::Sidebar`]. They share one Tab stop, and the
/// arrow keys, Home and End move through the rows of all of them.
#[derive(Default)]
pub(super) struct SidebarKeyboard {
    /// The rows of each menu as last drawn, by the sidebar item it is in and
    /// its order within that item.
    menus: RefCell<BTreeMap<(usize, usize), (Entity<MenuFocus>, Rc<[Rc<MenuRow>]>)>>,
    /// The menu the keyboard focus was last in.
    current: Cell<Option<(usize, usize)>>,
    /// The menus drawn in this frame, and the one that took the Tab stop.
    drawn: RefCell<Vec<(usize, usize)>>,
    tab_stop: Cell<Option<(usize, usize)>>,
    /// The sidebar items drawn in the last frame, menus or not.
    drawn_items: RefCell<BTreeSet<usize>>,
    /// The number of sidebar items and the list they are drawn in.
    len: Cell<usize>,
    list: RefCell<Option<ListState>>,
    /// A keyboard move waiting for an undrawn sidebar item to be drawn.
    pending: Cell<Option<Goal>>,
    attempts: Cell<usize>,
    resolve_scheduled: Cell<bool>,
}

/// Where a keyboard move goes, through the rows of every menu in the sidebar.
#[derive(Clone, Copy)]
enum Goal {
    /// The first enabled row in this sidebar item or after it.
    From(usize),
    /// The last enabled row in this sidebar item or before it.
    Through(usize),
    /// The enabled row after (or before) the row at this position of the
    /// menu at this key.
    Next((usize, usize), usize),
    Previous((usize, usize), usize),
}

/// The outcome of resolving a [`Goal`] against the drawn menus.
enum Resolution {
    /// Focus this row of the menu in this sidebar item.
    Focus(usize, Entity<MenuFocus>, ElementId),
    /// The undrawn sidebar item to draw first, as it may hold the target,
    /// and the move that continues from it once drawn.
    Reveal(usize, Goal),
    None,
}

thread_local! {
    /// The sidebar item being drawn, which the menus drawn in it join.
    static DRAWING: RefCell<Option<(Rc<SidebarKeyboard>, usize)>> = const { RefCell::new(None) };
}

impl SidebarKeyboard {
    /// Start a frame of a sidebar with `len` items.
    pub(super) fn begin_frame(&self, len: usize, list: &ListState) {
        self.menus.borrow_mut().retain(|&(ix, _), _| ix < len);
        self.drawn.borrow_mut().clear();
        self.drawn_items.borrow_mut().clear();
        self.tab_stop.set(None);
        self.len.set(len);
        *self.list.borrow_mut() = Some(list.clone());
    }

    /// Draw the sidebar item at `ix`, so that the menus in it join the sidebar.
    pub(super) fn draw_item<R>(
        self: &Rc<Self>,
        ix: usize,
        window: &mut Window,
        cx: &mut App,
        draw: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        self.menus.borrow_mut().retain(|&(item, _), _| item != ix);
        self.drawn.borrow_mut().retain(|&(item, _)| item != ix);
        self.drawn_items.borrow_mut().insert(ix);
        let outer = DRAWING.replace(Some((self.clone(), ix)));
        let element = draw(window, cx);
        DRAWING.set(outer);

        // A menu drawn before this item changed may have taken the Tab stop
        // that now belongs to another, or left one that now belongs to it.
        let tab_stop = self.find_tab_stop(window, cx);
        if tab_stop != self.tab_stop.get()
            && (self.tab_stop.get().is_some()
                || tab_stop.is_some_and(|key| self.drawn.borrow().contains(&key)))
        {
            window.on_next_frame(|window, _| window.refresh());
        }
        // A keyboard move waits for this frame to draw the item it revealed.
        if self.pending.get().is_some() && !self.resolve_scheduled.replace(true) {
            let this = self.clone();
            // Deferred to run once this frame has drawn every item.
            window.defer(cx, move |window, cx| {
                this.resolve_scheduled.set(false);
                if let Some(goal) = this.pending.take() {
                    this.go(goal, window, cx);
                }
            });
        }
        element
    }

    /// The menus of the items drawn in the last frame, in order. A menu of an
    /// item that scrolled out is left out: its rows are not on screen.
    fn drawn_menus(&self) -> Vec<((usize, usize), Entity<MenuFocus>, Rc<[Rc<MenuRow>]>)> {
        let drawn = self.drawn_items.borrow();
        self.menus
            .borrow()
            .iter()
            .filter(|((item, _), _)| drawn.contains(item))
            .map(|(key, (focus, rows))| (*key, focus.clone(), rows.clone()))
            .collect()
    }

    /// Resolve `goal` against the drawn menus. Every sidebar item between the
    /// start and the target must be drawn, else an undrawn one in between may
    /// hold the real target and is revealed first.
    fn resolve(&self, goal: Goal) -> Resolution {
        let menus = self.drawn_menus();
        let enabled: Vec<_> = menus
            .iter()
            .flat_map(|(key, menu, rows)| {
                rows.iter()
                    .enumerate()
                    .filter(|(_, row)| !row.disabled)
                    .map(move |(ix, row)| (*key, ix, menu, &row.id))
            })
            .collect();
        let len = self.len.get();
        if len == 0 {
            return Resolution::None;
        }
        let drawn = self.drawn_items.borrow();
        let undrawn = |mut range: std::ops::Range<usize>, forward: bool| {
            if forward {
                range.find(|ix| !drawn.contains(ix))
            } else {
                range.rev().find(|ix| !drawn.contains(ix))
            }
        };
        // The target and the first undrawn item on the way to it. A move
        // that has to reveal an item continues from that item, so it no
        // longer needs its start once the reveal scrolls the start out.
        let (target, gap, rest): (_, _, fn(usize) -> Goal) = match goal {
            Goal::From(from) => {
                let target = enabled.iter().find(|t| t.0.0 >= from);
                let end = target.map_or(len, |t| t.0.0);
                (target, undrawn(from..end, true), Goal::From)
            }
            Goal::Through(through) => {
                let target = enabled.iter().rev().find(|t| t.0.0 <= through);
                let start = target.map_or(0, |t| t.0.0 + 1);
                (
                    target,
                    undrawn(start..through.min(len - 1) + 1, false),
                    Goal::Through,
                )
            }
            Goal::Next(key, row) => {
                let Some(ix) = enabled.iter().position(|t| t.0 == key && t.1 == row) else {
                    return Resolution::None;
                };
                let target = enabled.get(ix + 1);
                (
                    target,
                    undrawn(key.0 + 1..target.map_or(len, |t| t.0.0), true),
                    Goal::From,
                )
            }
            Goal::Previous(key, row) => {
                let Some(ix) = enabled.iter().position(|t| t.0 == key && t.1 == row) else {
                    return Resolution::None;
                };
                let target = ix.checked_sub(1).and_then(|ix| enabled.get(ix));
                let start = target.map_or(0, |t| t.0.0 + 1);
                (target, undrawn(start..key.0, false), Goal::Through)
            }
        };
        match (gap, target) {
            (Some(gap), _) => Resolution::Reveal(gap, rest(gap)),
            (None, Some((key, _, menu, id))) => {
                Resolution::Focus(key.0, (*menu).clone(), (*id).clone())
            }
            (None, None) => Resolution::None,
        }
    }

    /// Move the keyboard focus to `goal`, scrolling an undrawn sidebar item
    /// into view first when it may hold the target.
    fn go(self: &Rc<Self>, goal: Goal, window: &mut Window, cx: &mut App) {
        match self.resolve(goal) {
            Resolution::Focus(item, menu, id) => {
                // A menu that was only measured, or scrolled out, has no rows
                // on screen to take the keyboard: scroll its item in, and the
                // row reveals itself once painted.
                if let Some(list) = self.list.borrow().as_ref()
                    && (list.item_is_above_viewport(item) != Some(false)
                        || list.item_is_below_viewport(item) != Some(false))
                {
                    list.scroll_to_reveal_item(item);
                    window.refresh();
                }
                remember_item(&menu, &id, cx);
                let handle = menu.read(cx).handle.clone();
                if !handle.is_focused(window) {
                    window.focus(&handle, cx);
                }
            }
            Resolution::Reveal(ix, rest) => {
                // Each reveal draws at least the item it reveals, so a move
                // takes at most one reveal per item; past that, give up
                // rather than scroll forever.
                let attempts = self.attempts.get() + 1;
                if let Some(list) = self.list.borrow().as_ref()
                    && attempts <= self.len.get()
                {
                    self.attempts.set(attempts);
                    list.scroll_to_reveal_item(ix);
                    self.pending.set(Some(rest));
                    window.refresh();
                }
            }
            Resolution::None => {}
        }
    }

    /// The sidebar the menu being drawn joins, and the key it is ordered by.
    fn join() -> Option<(Rc<Self>, (usize, usize))> {
        DRAWING.with_borrow(|drawing| {
            drawing.as_ref().map(|(sidebar, ix)| {
                let mut drawn = sidebar.drawn.borrow_mut();
                let order = drawn.iter().filter(|(item, _)| item == ix).count();
                drawn.push((*ix, order));
                (sidebar.clone(), (*ix, order))
            })
        })
    }

    /// The menu with the sidebar's Tab stop: the focused menu, else the one
    /// the focus was last in, else the first with an active item, else the
    /// first with an enabled item.
    fn find_tab_stop(&self, window: &Window, cx: &App) -> Option<(usize, usize)> {
        let menus = self.menus.borrow();
        let enabled = || {
            menus
                .iter()
                .filter(|(_, (_, rows))| rows.iter().any(|row| !row.disabled))
        };
        enabled()
            .find(|(_, (focus, _))| focus.read(cx).handle.is_focused(window))
            .or_else(|| enabled().find(|(key, _)| Some(**key) == self.current.get()))
            .or_else(|| {
                enabled().find(|(_, (_, rows))| rows.iter().any(|row| !row.disabled && row.active))
            })
            .or_else(|| enabled().next())
            .map(|(key, _)| *key)
    }

    /// Whether the menu at `key`, drawn now, takes the sidebar's Tab stop.
    fn take_tab_stop(&self, key: (usize, usize), window: &Window, cx: &App) -> bool {
        let take = self.find_tab_stop(window, cx) == Some(key);
        if take {
            self.tab_stop.set(Some(key));
        }
        take
    }
}

fn navigate_menu(
    event: &KeyDownEvent,
    focus: &Entity<MenuFocus>,
    rows: &Rc<[Rc<MenuRow>]>,
    current: usize,
    sidebar: Option<&(Rc<SidebarKeyboard>, (usize, usize))>,
    window: &mut Window,
    cx: &mut App,
) {
    if !focus.read(cx).handle.is_focused(window)
        || event.keystroke.modifiers.modified()
        || window.default_prevented()
    {
        return;
    }

    let current = rows
        .iter()
        .position(|row| !row.disabled && Some(&row.id) == focus.read(cx).item.as_ref())
        .unwrap_or(current);
    let row = &rows[current];
    let rtl = gpui_base::LayoutDirection::global(cx).is_rtl();
    let open_key = if rtl { "left" } else { "right" };
    let close_key = if rtl { "right" } else { "left" };
    let key = event.keystroke.key.as_str();
    let target = match key {
        "up" | "down" | "home" | "end" => {
            window.prevent_default();
            cx.stop_propagation();
            // Through the rows of every menu in the sidebar, or of this menu
            // alone.
            if let Some((sidebar, menu_key)) = sidebar {
                let goal = match key {
                    "up" => Goal::Previous(*menu_key, current),
                    "down" => Goal::Next(*menu_key, current),
                    "home" => Goal::From(0),
                    _ => Goal::Through(usize::MAX),
                };
                sidebar.pending.set(None);
                sidebar.attempts.set(0);
                sidebar.go(goal, window, cx);
                return;
            }
            let enabled: Vec<_> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| !row.disabled)
                .map(|(ix, _)| ix)
                .collect();
            let ix = enabled.iter().position(|&ix| ix == current);
            let target = match key {
                "up" => ix.and_then(|ix| ix.checked_sub(1)),
                "down" => ix.map(|ix| ix + 1),
                "home" => Some(0),
                _ => enabled.len().checked_sub(1),
            };
            if let Some(&target) = target.and_then(|ix| enabled.get(ix)) {
                remember_item(focus, &rows[target].id, cx);
            }
            return;
        }
        key if key == open_key && !row.collapsed => {
            if row.expanded {
                (current + 1..rows.len())
                    .find(|&ix| rows[ix].parent == Some(current) && !rows[ix].disabled)
            } else {
                if let Some(submenu) = &row.submenu {
                    set_submenu_open(submenu, true, cx);
                }
                None
            }
        }
        key if key == close_key => {
            if row.expanded {
                if let Some(submenu) = &row.submenu {
                    set_submenu_open(submenu, false, cx);
                }
                None
            } else {
                std::iter::successors(row.parent, |&ix| rows[ix].parent)
                    .find(|&ix| !rows[ix].disabled)
            }
        }
        "enter" | "space" => {
            window.prevent_default();
            cx.stop_propagation();
            if !event.is_held {
                let button = if key == "enter" {
                    KeyboardButton::Enter
                } else {
                    KeyboardButton::Space
                };
                let click = ClickEvent::Keyboard(KeyboardClickEvent {
                    button,
                    bounds: row.bounds.get(),
                });
                row.activate(&click, window, cx);
            }
            return;
        }
        _ => return,
    };

    window.prevent_default();
    cx.stop_propagation();
    if let Some(target) = target {
        remember_item(focus, &rows[target].id, cx);
    }
}

/// Menu for the [`super::Sidebar`]
#[derive(Clone)]
pub struct SidebarMenu {
    style: StyleRefinement,
    collapsed: bool,
    items: Vec<SidebarMenuItem>,
    focus_handle: Option<FocusHandle>,
}

impl SidebarMenu {
    /// Create a new SidebarMenu
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            items: Vec::new(),
            collapsed: false,
            focus_handle: None,
        }
    }

    /// Take the keyboard focus with the given handle, so its owner can focus
    /// the menu. Without one, the menu keeps its own.
    pub(crate) fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Add a [`SidebarMenuItem`] child menu item to the sidebar menu.
    ///
    /// See also [`SidebarMenu::children`].
    pub fn child(mut self, child: impl Into<SidebarMenuItem>) -> Self {
        self.items.push(child.into());
        self
    }

    /// Add multiple [`SidebarMenuItem`] child menu items to the sidebar menu.
    ///
    /// Like [`SidebarMenu::child`], this adds to the items already added.
    pub fn children(
        mut self,
        children: impl IntoIterator<Item = impl Into<SidebarMenuItem>>,
    ) -> Self {
        self.items.extend(children.into_iter().map(Into::into));
        self
    }
}

impl Collapsible for SidebarMenu {
    fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }
}

impl SidebarItem for SidebarMenu {
    fn render(
        self,
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let id = id.into();
        let focus = window.use_keyed_state(
            ElementId::NamedChild(id.clone().into(), "keyboard-focus".into()),
            cx,
            |_, cx| MenuFocus {
                handle: self
                    .focus_handle
                    .clone()
                    .unwrap_or_else(|| cx.focus_handle()),
                item: None,
                revealed_item: RefCell::new(None),
            },
        );
        if let Some(handle) = self.focus_handle
            && focus.read(cx).handle != handle
        {
            focus.update(cx, |focus, _| focus.handle = handle);
        }
        let mut rows = Vec::new();
        let items: Vec<_> = self
            .items
            .into_iter()
            .enumerate()
            .map(|(ix, item)| {
                let row_id = item.row_id(&id, ix);
                item.collapsed(self.collapsed)
                    .prepare(row_id, None, &mut rows, window, cx)
            })
            .collect();
        let rows: Rc<[Rc<MenuRow>]> = rows.into();
        let remembered = focus.read(cx).item.as_ref();
        let current = rows
            .iter()
            .position(|row| !row.disabled && Some(&row.id) == remembered)
            .or_else(|| rows.iter().position(|row| !row.disabled && row.active))
            .or_else(|| rows.iter().position(|row| !row.disabled));
        let handle = focus.read(cx).handle.clone();
        let focused = handle.is_focused(window);
        // In a sidebar, the menus share one Tab stop.
        let sidebar = SidebarKeyboard::join();
        let tab_stop = current.is_some()
            && sidebar.as_ref().is_none_or(|(sidebar, key)| {
                sidebar
                    .menus
                    .borrow_mut()
                    .insert(*key, (focus.clone(), rows.clone()));
                if focused {
                    sidebar.current.set(Some(*key));
                }
                sidebar.take_tab_stop(*key, window, cx)
            });
        let handle = handle.tab_stop(tab_stop);
        if !focused {
            focus.read(cx).revealed_item.take();
        }
        let current = current.map(|ix| (ix, rows[ix].id.clone()));

        let children: Vec<_> = items
            .into_iter()
            .map(|item| {
                item.render(
                    Some(&focus),
                    current.as_ref().filter(|_| focused).map(|(_, id)| id),
                    window,
                    cx,
                )
            })
            .collect();

        v_flex()
            .id(id)
            .test_support()
            .role(Role::Tree)
            .gap_2()
            .refine_style(&self.style)
            .when(current.is_some() || focused, |this| {
                this.track_focus(&handle)
            })
            .when_some(current, |this, (current, _)| {
                this.on_key_down(move |event, window, cx| {
                    navigate_menu(event, &focus, &rows, current, sidebar.as_ref(), window, cx);
                })
            })
            .children(children)
    }
}

impl Styled for SidebarMenu {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// Menu item for the [`SidebarMenu`]
#[derive(Clone)]
pub struct SidebarMenuItem {
    id: Option<ElementId>,
    icon: Option<Icon>,
    label: SharedString,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    label_style: StyleRefinement,
    style: StyleRefinement,
    handler: ItemClick,
    active: bool,
    default_open: bool,
    open_request: bool,
    click_to_open: bool,
    collapsed: bool,
    click_to_toggle: bool,
    children: Vec<Self>,
    suffix: Option<Rc<dyn Fn(&mut Window, &mut App) -> AnyElement + 'static>>,
    disabled: bool,
    context_menu: Option<Rc<dyn Fn(PopupMenu, &mut Window, &mut App) -> PopupMenu + 'static>>,
}

impl SidebarMenuItem {
    /// Create a new [`SidebarMenuItem`] with a label.
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            id: None,
            icon: None,
            label: label.into(),
            accessibility_label: None,
            accessibility_id: None,
            label_style: StyleRefinement::default(),
            style: StyleRefinement::default(),
            handler: Rc::new(|_, _, _| {}),
            active: false,
            collapsed: false,
            default_open: false,
            open_request: false,
            click_to_open: false,
            click_to_toggle: false,
            children: Vec::new(),
            suffix: None,
            disabled: false,
            context_menu: None,
        }
    }

    /// Set a stable identity for the item. Without one an item is identified
    /// by its position, so the keyboard focus and an open submenu stay at that
    /// position when items are inserted or reordered before it.
    ///
    /// The id must be unique within its menu: two items with the same id share
    /// the keyboard focus and a submenu's open state.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Set the icon for the menu item
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Set the style for the label
    pub fn label_style(mut self, style: StyleRefinement) -> Self {
        self.label_style = style;
        self
    }

    /// Set the accessibility label of the item row.
    ///
    /// Defaults to the visible label text.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set the active state of the menu item
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Add a click handler to the menu item
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.handler = Rc::new(handler);
        self
    }

    /// Set the collapsed state of the menu item
    pub fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }

    /// Set the default open state of the Submenu, default is `false`.
    ///
    /// This only used on initial render, the internal state will be used afterwards.
    pub fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    /// Open the submenu on this render, as clicking the item would. Later
    /// renders keep whatever the user makes of it.
    pub(crate) fn request_open(mut self, request: bool) -> Self {
        self.open_request = request;
        self
    }

    /// Set whether clicking the menu item open the submenu.
    ///
    /// Default is `false`.
    ///
    /// If `false` we only handle open/close via the caret button.
    pub fn click_to_open(mut self, click_to_open: bool) -> Self {
        self.click_to_open = click_to_open;
        self
    }

    /// Set whether clicking the menu item toggles the submenu.
    ///
    /// If click_to_open is `true`, this has no effect.
    ///
    /// Default is `false`.
    pub fn click_to_toggle(mut self, click_to_toggle: bool) -> Self {
        self.click_to_toggle = click_to_toggle;
        self
    }

    /// Add multiple child items to the submenu, keeping the ones already added.
    pub fn children(mut self, children: impl IntoIterator<Item = impl Into<Self>>) -> Self {
        self.children.extend(children.into_iter().map(Into::into));
        self
    }

    /// Set the suffix for the menu item.
    pub fn suffix<F, E>(mut self, builder: F) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.suffix = Some(Rc::new(move |window, cx| {
            builder(window, cx).into_any_element()
        }));
        self
    }

    /// Set disabled flat for menu item.
    pub fn disable(mut self, disable: bool) -> Self {
        self.disabled = disable;
        self
    }

    fn is_submenu(&self) -> bool {
        self.children.len() > 0
    }

    fn collapsed_tooltip(&self) -> Option<SharedString> {
        (self.collapsed && self.icon.is_some()).then(|| self.label.clone())
    }

    /// Accessible name for the submenu caret: the toggle is icon-only,
    /// so assistive tech needs the item it acts on.
    fn caret_accessibility_label(&self) -> SharedString {
        format!("Toggle {} submenu", self.label).into()
    }

    /// Set the context menu for the menu item.
    pub fn context_menu(
        mut self,
        f: impl Fn(PopupMenu, &mut Window, &mut App) -> PopupMenu + 'static,
    ) -> Self {
        self.context_menu = Some(Rc::new(f));
        self
    }
}

impl FluentBuilder for SidebarMenuItem {}

impl Collapsible for SidebarMenuItem {
    fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }
}

impl SidebarItem for SidebarMenuItem {
    fn render(
        self,
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        self.prepare(id.into(), None, &mut Vec::new(), window, cx)
            .render(None, None, window, cx)
    }
}

struct PreparedItem {
    item: SidebarMenuItem,
    row: Rc<MenuRow>,
    children: Vec<PreparedItem>,
}

impl SidebarMenuItem {
    /// The item's row id under its menu or parent item: its own id when it has
    /// one, else its position. The item's id is kept as it is, so an integer
    /// id and a string id that read the same are two rows.
    fn row_id(&self, parent: &ElementId, ix: usize) -> ElementId {
        match &self.id {
            Some(id) => ElementId::NamedChild(Arc::new(id.clone()), parent.to_string().into()),
            None => format!("{parent}-{ix}").into(),
        }
    }

    fn prepare(
        mut self,
        id: ElementId,
        parent: Option<usize>,
        rows: &mut Vec<Rc<MenuRow>>,
        window: &mut Window,
        cx: &mut App,
    ) -> PreparedItem {
        let default_open = self.default_open;
        let open_state = self.is_submenu().then(|| {
            let state = window.use_keyed_state(id.clone(), cx, |_, _| default_open);
            if self.open_request {
                // Read below in this same render, so nothing to notify.
                state.update(cx, |open, _| *open = true);
            }
            state
        });
        let expanded = !self.collapsed && open_state.as_ref().is_some_and(|state| *state.read(cx));
        let row = Rc::new(MenuRow {
            id,
            parent,
            active: self.active,
            disabled: self.disabled,
            expanded,
            collapsed: self.collapsed,
            submenu: open_state,
            bounds: Cell::default(),
            click_to_open: self.click_to_open,
            click_to_toggle: self.click_to_toggle,
            handler: self.handler.clone(),
        });
        let index = rows.len();
        rows.push(row.clone());
        let children = if expanded {
            std::mem::take(&mut self.children)
                .into_iter()
                .enumerate()
                .map(|(ix, item)| {
                    let row_id = item.row_id(&row.id, ix);
                    item.prepare(row_id, Some(index), rows, window, cx)
                })
                .collect()
        } else {
            Vec::new()
        };
        PreparedItem {
            item: self,
            row,
            children,
        }
    }
}

/// Attach a row's context menu to a container around the row instead of the
/// row element itself, so the row keeps its own accessibility node.
fn with_context_menu(
    row: AnyElement,
    context_menu: Option<Rc<dyn Fn(PopupMenu, &mut Window, &mut App) -> PopupMenu + 'static>>,
) -> AnyElement {
    match context_menu {
        Some(context_menu) => div()
            .context_menu(move |menu, window, cx| context_menu(menu, window, cx))
            .child(row)
            .into_any_element(),
        None => row,
    }
}

impl PreparedItem {
    fn render(
        self,
        focus: Option<&Entity<MenuFocus>>,
        focused_item: Option<&ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let Self {
            item,
            row,
            children,
        } = self;
        let collapsed_tooltip = item.collapsed_tooltip();
        let label_text = item.label.clone();
        let accessibility_label = item.accessibility_label.clone();
        let is_submenu = row.submenu.is_some();
        let is_collapsed = item.collapsed;
        let is_active = item.active;
        let is_hoverable = !is_active && !item.disabled;
        let is_disabled = item.disabled;
        let is_open = row.expanded;
        let is_focused = focused_item == Some(&row.id);
        let rtl = gpui_base::LayoutDirection::global(cx).is_rtl();
        let context_menu = item.context_menu.clone();

        div()
            .when_some(focus.cloned(), |this, focus| {
                let row = row.clone();
                this.on_children_prepainted(move |bounds, window, cx| {
                    if let Some(&bounds) = bounds.first() {
                        row.bounds.set(bounds);
                        if is_focused && window.last_input_was_keyboard() {
                            let mut revealed = focus.read(cx).revealed_item.borrow_mut();
                            if revealed.as_ref() != Some(&row.id) {
                                *revealed = Some(row.id.clone());
                                // Reveal a new keyboard target without snapping back after scrolling.
                                window.request_autoscroll(bounds);
                            }
                        }
                    }
                })
            })
            .id(row.id.clone())
            .test_support()
            .w_full()
            .child(
                h_flex()
                    .flex_row_dir(cx)
                    .size_full()
                    .id("sidebar-item")
                    .test_support()
                    .role(Role::TreeItem)
                    .aria_label(accessibility_label.unwrap_or_else(|| label_text.clone()))
                    .when_some(item.accessibility_id.clone(), |this, id| {
                        this.accessibility_id(id)
                    })
                    .aria_selected(is_active)
                    .when(is_focused, |this| this.aria_active_descendant())
                    .when(is_submenu && !is_collapsed, |this| {
                        this.aria_expanded(is_open)
                    })
                    .overflow_x_hidden()
                    .flex_shrink_0()
                    .p_2()
                    .gap_x_2()
                    .rounded(cx.theme().radius)
                    .text_sm()
                    .refine_style(&item.style)
                    .when(is_hoverable, |this| {
                        this.hover(|this| {
                            this.bg(cx.theme().sidebar_accent.opacity(0.8))
                                .text_color(cx.theme().sidebar_accent_foreground)
                        })
                    })
                    .when(is_active, |this| {
                        this.font_medium()
                            .bg(cx.theme().tokens.sidebar_accent)
                            .text_color(cx.theme().sidebar_accent_foreground)
                    })
                    .when_some(item.icon.clone(), |this, icon| this.child(icon))
                    .when(is_collapsed, |this| {
                        this.justify_center().when(is_active, |this| {
                            this.bg(cx.theme().tokens.sidebar_accent)
                                .text_color(cx.theme().sidebar_accent_foreground)
                        })
                    })
                    .when(!is_collapsed, |this| {
                        this.h_7()
                            .child(
                                h_flex()
                                    .flex_row_dir(cx)
                                    .flex_1()
                                    .gap_x_2()
                                    .justify_between()
                                    .overflow_x_hidden()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_start(cx)
                                            .refine_style(&item.label_style)
                                            .child(item.label.clone()),
                                    )
                                    .when_some(item.suffix.clone(), |this, suffix| {
                                        this.child(suffix(window, cx).into_any_element())
                                    }),
                            )
                            .when_some(row.submenu.clone(), |this, open_state| {
                                this.child(
                                    Button::new("caret")
                                        .xsmall()
                                        .ghost()
                                        .tab_stop(focus.is_none())
                                        .disabled(is_disabled)
                                        .accessibility_label(item.caret_accessibility_label())
                                        .aria_expanded(is_open)
                                        .icon(
                                            // Points toward the end edge while
                                            // closed and turns down when open.
                                            Icon::new(if rtl {
                                                IconName::ChevronLeft
                                            } else {
                                                IconName::ChevronRight
                                            })
                                            .size_4()
                                            .when(
                                                is_open,
                                                |this| {
                                                    // A quarter turn toward down: clockwise
                                                    // from right, counter-clockwise from left.
                                                    this.rotate(percentage(
                                                        if rtl { 270. } else { 90. } / 360.,
                                                    ))
                                                },
                                            ),
                                        )
                                        .when(!is_disabled, |this| {
                                            this.on_click({
                                                move |_, _, cx| {
                                                    // Avoid trigger item click, just expand/collapse submenu
                                                    cx.stop_propagation();
                                                    set_submenu_open(
                                                        &open_state,
                                                        !*open_state.read(cx),
                                                        cx,
                                                    );
                                                }
                                            })
                                        }),
                                )
                            })
                    })
                    .when(is_disabled, |this| {
                        this.text_color(cx.theme().muted_foreground)
                    })
                    .when(!is_disabled, |this| {
                        this.on_click({
                            let focus = focus.cloned();
                            let row = row.clone();
                            move |ev, window, cx| {
                                if let Some(focus) = &focus {
                                    remember_item(focus, &row.id, cx);
                                }
                                row.activate(ev, window, cx);
                            }
                        })
                    })
                    .when(is_focused && window.last_input_was_keyboard(), |this| {
                        this.focus_ring_style(window, cx)
                    })
                    .map(|this| {
                        if let Some(tooltip) = collapsed_tooltip {
                            this.managed_tooltip_at(Placement::Right, move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                        } else {
                            this
                        }
                    })
                    .a11y_disabled(is_disabled)
                    .into_any_element()
                    .map(|row| with_context_menu(row, context_menu)),
            )
            .when(is_open, |this| {
                this.child(
                    v_flex()
                        .id("sidebar-submenu")
                        .test_support()
                        .role(Role::Group)
                        .border_s(gpui::px(1.), cx)
                        .border_color(cx.theme().sidebar_border)
                        .gap_1()
                        .ms(gpui::rems(0.875), cx)
                        .ps(gpui::rems(0.625), cx)
                        .py_0p5()
                        .children(
                            children
                                .into_iter()
                                .map(|item| item.render(focus, focused_item, window, cx)),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Styled for SidebarMenuItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_icon_item_uses_label_as_tooltip() {
        let item = SidebarMenuItem::new("Projects")
            .icon(Icon::default())
            .collapsed(true);

        assert_eq!(item.collapsed_tooltip().as_deref(), Some("Projects"));
    }

    #[test]
    fn expanded_or_iconless_item_has_no_collapsed_tooltip() {
        let expanded = SidebarMenuItem::new("Projects").icon(Icon::default());
        let iconless = SidebarMenuItem::new("Projects").collapsed(true);

        assert!(expanded.collapsed_tooltip().is_none());
        assert!(iconless.collapsed_tooltip().is_none());
    }

    #[test]
    fn stores_an_explicit_item_id() {
        assert_eq!(SidebarMenuItem::new("Inbox").id, None);
        assert_eq!(
            SidebarMenuItem::new("Inbox").id("inbox").id,
            Some(ElementId::from("inbox"))
        );
    }

    #[test]
    fn an_integer_id_and_a_string_id_are_two_rows() {
        let menu = ElementId::from("menu");
        let row = |item: SidebarMenuItem| item.row_id(&menu, 0);

        assert_ne!(
            row(SidebarMenuItem::new("Five").id(5usize)),
            row(SidebarMenuItem::new("Five").id("5"))
        );
        assert_ne!(
            row(SidebarMenuItem::new("Inbox").id("inbox")),
            row(SidebarMenuItem::new("Inbox")),
            "an id is no position"
        );
        assert_eq!(
            row(SidebarMenuItem::new("Inbox").id("inbox")),
            row(SidebarMenuItem::new("Inbox, renamed").id("inbox"))
        );
    }

    #[test]
    fn submenu_caret_is_named_after_the_item() {
        let item =
            SidebarMenuItem::new("Projects").children(vec![SidebarMenuItem::new("Overview")]);

        assert_eq!(item.caret_accessibility_label(), "Toggle Projects submenu");
    }

    #[gpui::test]
    fn menu_has_tree_role(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render};

        struct MenuHarness;

        impl Render for MenuHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let element = SidebarMenu::new()
                    .child(SidebarMenuItem::new("Inbox"))
                    .render("menu", window, cx)
                    .into_element();
                assert_eq!(gpui::Element::a11y_role(&element), Some(Role::Tree));
                div()
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| MenuHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_disabled_item_marks_its_tree_item_node_disabled(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render};
        use gpui_base::test_support::find_all;

        struct MenuHarness;

        impl Render for MenuHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                SidebarMenu::new()
                    .child(SidebarMenuItem::new("Inbox"))
                    .child(SidebarMenuItem::new("Archive").disable(true))
                    .child(
                        SidebarMenuItem::new("Deleted")
                            .disable(true)
                            .context_menu(|menu, _, _| menu),
                    )
                    .render("menu", window, cx)
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| MenuHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, _| {
            let items = find_all(window, &[], &"sidebar-item".into());
            let disabled = |label: &str| {
                items
                    .iter()
                    .find(|item| item.label() == Some(label))
                    .unwrap_or_else(|| panic!("missing item {label}"))
                    .disabled()
            };
            assert_eq!(disabled("Inbox"), None);
            assert_eq!(disabled("Archive"), Some(true));
            assert_eq!(disabled("Deleted"), Some(true));
        });
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_context_menu_row_still_opens_its_menu(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, point, px};
        use gpui_base::test_support::find;
        use std::cell::Cell;

        use crate::menu::PopupMenuItem;

        struct MenuHarness {
            clicked: Rc<Cell<usize>>,
        }

        impl Render for MenuHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let clicked = self.clicked.clone();
                SidebarMenu::new()
                    .child(
                        SidebarMenuItem::new("Inbox").context_menu(move |menu, _, _| {
                            let clicked = clicked.clone();
                            menu.item(
                                PopupMenuItem::new("Favorite")
                                    .on_click(move |_, _, _| clicked.set(clicked.get() + 1)),
                            )
                        }),
                    )
                    .render("menu", window, cx)
            }
        }

        cx.update(crate::init);
        let clicked = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let clicked = clicked.clone();
            move |_, _| MenuHarness { clicked }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let press = cx.update(|window, _| {
            find(window, &[], &"sidebar-item".into())
                .expect("row is drawn")
                .bounds()
                .origin
                + point(px(10.), px(10.))
        });
        cx.simulate_mouse_down(press, gpui::MouseButton::Right, Default::default());
        cx.simulate_mouse_up(press, gpui::MouseButton::Right, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // The first item sits at the menu's content padding, right of and below the press.
        let item = press + point(px(30.), px(17.));
        cx.simulate_mouse_move(item, None, Default::default());
        cx.simulate_click(item, Default::default());
        cx.run_until_parked();

        assert_eq!(
            clicked.get(),
            1,
            "the item's on_click must fire exactly once"
        );
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn open_submenu_is_a_group_and_its_item_is_expanded(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render};
        use gpui_base::test_support::{find, find_all};

        struct MenuHarness {
            collapsed: bool,
        }

        impl Render for MenuHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                SidebarMenu::new()
                    .collapsed(self.collapsed)
                    .child(
                        SidebarMenuItem::new("Projects")
                            .default_open(true)
                            .children([SidebarMenuItem::new("Overview")]),
                    )
                    .child(SidebarMenuItem::new("Archive").children([SidebarMenuItem::new("2025")]))
                    .child(SidebarMenuItem::new("Inbox"))
                    .render("menu", window, cx)
            }
        }

        cx.update(crate::init);
        let (harness, cx) = cx.add_window_view(|_, _| MenuHarness { collapsed: false });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, _| {
            let menu = find(window, &[], &"menu".into()).expect("menu is drawn");
            assert_eq!(menu.role(), Some(Role::Tree));

            let submenu =
                find(window, &[], &"sidebar-submenu".into()).expect("open submenu is drawn");
            assert_eq!(submenu.role(), Some(Role::Group));

            let items = find_all(window, &[], &"sidebar-item".into());
            let expanded = |label: &str| {
                let item = items
                    .iter()
                    .find(|item| item.label() == Some(label))
                    .unwrap_or_else(|| panic!("missing item {label}"));
                assert_eq!(item.role(), Some(Role::TreeItem));
                item.expanded()
            };
            assert_eq!(expanded("Projects"), Some(true));
            assert_eq!(expanded("Archive"), Some(false));
            assert_eq!(expanded("Overview"), None);
            assert_eq!(expanded("Inbox"), None);

            let carets = find_all(window, &[], &"caret".into());
            let caret_expanded = |label: &str| {
                carets
                    .iter()
                    .find(|caret| caret.label() == Some(label))
                    .unwrap_or_else(|| panic!("missing caret {label}"))
                    .expanded()
            };
            assert_eq!(caret_expanded("Toggle Projects submenu"), Some(true));
            assert_eq!(caret_expanded("Toggle Archive submenu"), Some(false));
        });

        // Collapsed to icons, a submenu cannot be opened, so no row reports it.
        cx.update(|window, cx| {
            harness.update(cx, |harness, cx| {
                harness.collapsed = true;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        cx.update(|window, _| {
            assert!(find(window, &[], &"sidebar-submenu".into()).is_none());
            let items = find_all(window, &[], &"sidebar-item".into());
            assert!(!items.is_empty());
            for item in items {
                assert_eq!(item.expanded(), None, "{:?}", item.label());
            }
        });
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_disabled_item_caret_keeps_its_submenu_closed(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, MouseButton, Render};
        use gpui_base::test_support::find_all;

        struct MenuHarness;

        impl Render for MenuHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                SidebarMenu::new()
                    .child(
                        SidebarMenuItem::new("Archived")
                            .disable(true)
                            .children([SidebarMenuItem::new("Old")]),
                    )
                    .render("disabled-menu", window, cx)
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| MenuHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let caret = cx
            .update(|window, _| {
                find_all(window, &[], &"caret".into())
                    .into_iter()
                    .find(|caret| caret.label() == Some("Toggle Archived submenu"))
            })
            .expect("the disabled item shows its caret");
        assert_eq!(
            caret.disabled(),
            Some(true),
            "the caret follows the disabled row"
        );

        let position = caret.bounds().center();
        cx.simulate_mouse_down(position, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let submenus = cx.update(|window, _| find_all(window, &[], &"sidebar-submenu".into()));
        assert!(
            submenus.is_empty(),
            "a disabled item keeps its submenu closed"
        );
    }

    #[test]
    fn children_keeps_the_items_added_before_it() {
        let menu = SidebarMenu::new()
            .child(SidebarMenuItem::new("Inbox"))
            .children([SidebarMenuItem::new("Archive")])
            .child(SidebarMenuItem::new("Trash"));
        let labels: Vec<_> = menu.items.iter().map(|item| item.label.clone()).collect();
        assert_eq!(labels, ["Inbox", "Archive", "Trash"]);

        let item = SidebarMenuItem::new("Projects")
            .children([SidebarMenuItem::new("Design")])
            .children([SidebarMenuItem::new("Engineering")]);
        let labels: Vec<_> = item
            .children
            .iter()
            .map(|item| item.label.clone())
            .collect();
        assert_eq!(labels, ["Design", "Engineering"]);
    }
}
