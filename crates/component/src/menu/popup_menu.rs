use crate::ThemeStyled as _;
use crate::actions::{Cancel, Confirm, SelectDown, SelectFirst, SelectLast, SelectUp};
use crate::actions::{SelectLeft, SelectRight};
use crate::beyond_window::{ExtendBeyondWindow as _, extends_beyond_window, popup_room_height};
use crate::menu::menu_item::MenuItemElement;
use crate::scroll::ScrollableElement;
use crate::sheet::in_sheet;
use crate::styled::concentric_radius;
use crate::window_border::{popup_must_avoid_shadow, window_frame_bounds};
use crate::{ActiveTheme, ElementExt, Icon, IconName, Sizable as _, h_flex, v_flex};
use crate::{Side, Size, kbd::Kbd};
use gpui::{
    Action, Anchor, AnyElement, App, AppContext, AvailableSpace, Bounds, Context, DismissEvent,
    Edges, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Pixels, Rems, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, WindowId, anchored, canvas, deferred,
    div, prelude::FluentBuilder, px, rems,
};
use gpui::{ClickEvent, KeyDownEvent, MouseDownEvent, OwnedMenuItem, Point, Subscription, Task};
use gpui_base::{
    Align, LayoutDirection, LogicalStyledExt as _, Placement, Positioner, TestSupportExt as _,
};

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

const CONTEXT: &str = "PopupMenu";

/// How many frames a newly opened scrollable menu waits for its items to be
/// measured before it gives up scrolling to the checked item.
const SCROLL_TO_CHECKED_FRAMES: u8 = 4;

/// Menus with more items than this count as `scrollable`: they stop at half
/// the window's height. Shorter ones have no limit of their own.
const SCROLLABLE_ITEM_COUNT: usize = 20;

/// Distance kept between a menu and the window edge, as its popup keeps it.
const WINDOW_MARGIN: Pixels = px(8.);

/// Distance kept between a submenu and the window edge.
const SUBMENU_WINDOW_MARGIN: Pixels = px(4.);

/// The longest pause between two typed letters that keeps them in one prefix.
/// After a longer pause, the next letter starts a new prefix.
pub(crate) const TYPE_SELECT_TIMEOUT: Duration = Duration::from_secs(1);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", Confirm { secondary: false }, Some(CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(CONTEXT)),
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("home", SelectFirst, Some(CONTEXT)),
        KeyBinding::new("end", SelectLast, Some(CONTEXT)),
        KeyBinding::new("left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(CONTEXT)),
    ]);
}

/// An menu item in a popup menu.
pub enum PopupMenuItem {
    /// A menu separator item.
    Separator,
    /// A non-interactive label item.
    Label(SharedString),
    /// A standard menu item.
    Item {
        icon: Option<Icon>,
        label: SharedString,
        disabled: bool,
        checked: bool,
        /// Destructive command: the label, icon, and highlight use the theme danger color.
        danger: bool,
        is_link: bool,
        action: Option<Box<dyn Action>>,
        // For link item
        handler: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
    },
    /// A menu item with custom element render.
    ElementItem {
        icon: Option<Icon>,
        /// The name assistive technology reads, set with
        /// [`PopupMenuItem::accessibility_label`].
        accessibility_label: Option<SharedString>,
        disabled: bool,
        checked: bool,
        action: Option<Box<dyn Action>>,
        render: Box<dyn Fn(&mut Window, &mut App) -> AnyElement + 'static>,
        handler: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
    },
    /// A submenu item that opens another popup menu.
    Submenu {
        icon: Option<Icon>,
        label: SharedString,
        disabled: bool,
        menu: Entity<PopupMenu>,
    },
}

impl FluentBuilder for PopupMenuItem {}
impl PopupMenuItem {
    /// Create a new menu item with the given label.
    #[inline]
    pub fn new(label: impl Into<SharedString>) -> Self {
        PopupMenuItem::Item {
            icon: None,
            label: label.into(),
            disabled: false,
            checked: false,
            danger: false,
            action: None,
            is_link: false,
            handler: None,
        }
    }

    /// Create a new menu item with custom element render.
    #[inline]
    pub fn element<F, E>(builder: F) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        PopupMenuItem::ElementItem {
            icon: None,
            accessibility_label: None,
            disabled: false,
            checked: false,
            action: None,
            render: Box::new(move |window, cx| builder(window, cx).into_any_element()),
            handler: None,
        }
    }

    /// Create a new submenu item that opens another popup menu.
    #[inline]
    pub fn submenu(label: impl Into<SharedString>, menu: Entity<PopupMenu>) -> Self {
        PopupMenuItem::Submenu {
            icon: None,
            label: label.into(),
            disabled: false,
            menu,
        }
    }

    /// Create a separator menu item.
    #[inline]
    pub fn separator() -> Self {
        PopupMenuItem::Separator
    }

    /// Creates a label menu item.
    #[inline]
    pub fn label(label: impl Into<SharedString>) -> Self {
        PopupMenuItem::Label(label.into())
    }

    /// Set the icon for the menu item.
    ///
    /// Only works for [`PopupMenuItem::Item`], [`PopupMenuItem::ElementItem`] and [`PopupMenuItem::Submenu`].
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        match &mut self {
            PopupMenuItem::Item { icon: i, .. } => {
                *i = Some(icon.into());
            }
            PopupMenuItem::ElementItem { icon: i, .. } => {
                *i = Some(icon.into());
            }
            PopupMenuItem::Submenu { icon: i, .. } => {
                *i = Some(icon.into());
            }
            _ => {}
        }
        self
    }

    /// Set the name assistive technology reads for an item drawn by
    /// [`PopupMenuItem::element`], which has no label of its own to read:
    /// without one, a screen reader announces it as an unnamed menu item.
    /// Typing the start of the name highlights the item.
    ///
    /// Only works for [`PopupMenuItem::ElementItem`]; the other items are
    /// named by their label.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        if let PopupMenuItem::ElementItem {
            accessibility_label,
            ..
        } = &mut self
        {
            *accessibility_label = Some(label.into());
        }
        self
    }

    /// Set the action for the menu item.
    ///
    /// Only works for [`PopupMenuItem::Item`] and [`PopupMenuItem::ElementItem`].
    pub fn action(mut self, action: Box<dyn Action>) -> Self {
        match &mut self {
            PopupMenuItem::Item { action: a, .. } => {
                *a = Some(action);
            }
            PopupMenuItem::ElementItem { action: a, .. } => {
                *a = Some(action);
            }
            _ => {}
        }
        self
    }

    /// Set the disabled state for the menu item.
    ///
    /// Only works for [`PopupMenuItem::Item`], [`PopupMenuItem::ElementItem`] and [`PopupMenuItem::Submenu`].
    pub fn disabled(mut self, disabled: bool) -> Self {
        match &mut self {
            PopupMenuItem::Item { disabled: d, .. } => {
                *d = disabled;
            }
            PopupMenuItem::ElementItem { disabled: d, .. } => {
                *d = disabled;
            }
            PopupMenuItem::Submenu { disabled: d, .. } => {
                *d = disabled;
            }
            _ => {}
        }
        self
    }

    /// Set checked state for the menu item.
    ///
    /// NOTE: If `check_side` is [`Side::Left`], the icon will replace with a check icon.
    pub fn checked(mut self, checked: bool) -> Self {
        match &mut self {
            PopupMenuItem::Item { checked: c, .. } => {
                *c = checked;
            }
            PopupMenuItem::ElementItem { checked: c, .. } => {
                *c = checked;
            }
            _ => {}
        }
        self
    }

    /// Mark the item as a destructive action such as delete, stop, or close.
    ///
    /// Uses the theme danger color for the label, icon, and hover/selection highlight;
    /// a disabled destructive item falls back to `muted_foreground`.
    ///
    /// Only works for [`PopupMenuItem::Item`].
    pub fn danger(mut self) -> Self {
        if let PopupMenuItem::Item { danger, .. } = &mut self {
            *danger = true;
        }
        self
    }

    /// Add a click handler for the menu item.
    ///
    /// Only works for [`PopupMenuItem::Item`] and [`PopupMenuItem::ElementItem`].
    pub fn on_click<F>(mut self, handler: F) -> Self
    where
        F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    {
        match &mut self {
            PopupMenuItem::Item { handler: h, .. } => {
                *h = Some(Rc::new(handler));
            }
            PopupMenuItem::ElementItem { handler: h, .. } => {
                *h = Some(Rc::new(handler));
            }
            _ => {}
        }
        self
    }

    /// Create a link menu item.
    #[inline]
    pub fn link(label: impl Into<SharedString>, href: impl Into<String>) -> Self {
        let href = href.into();
        PopupMenuItem::Item {
            icon: None,
            label: label.into(),
            disabled: false,
            checked: false,
            danger: false,
            action: None,
            is_link: true,
            handler: Some(Rc::new(move |_, _, cx| cx.open_url(&href))),
        }
    }

    #[inline]
    fn is_clickable(&self) -> bool {
        !matches!(self, PopupMenuItem::Separator)
            && matches!(
                self,
                PopupMenuItem::Item {
                    disabled: false,
                    ..
                } | PopupMenuItem::ElementItem {
                    disabled: false,
                    ..
                } | PopupMenuItem::Submenu {
                    disabled: false,
                    ..
                }
            )
    }

    #[inline]
    fn is_separator(&self) -> bool {
        matches!(self, PopupMenuItem::Separator)
    }

    /// Whether the row is a menu item for accessibility. Separators and group
    /// labels are presentational, so they are not counted in the item set.
    #[inline]
    fn is_menu_item(&self) -> bool {
        !matches!(self, PopupMenuItem::Separator | PopupMenuItem::Label(_))
    }

    fn has_left_icon(&self, check_side: Side) -> bool {
        match self {
            PopupMenuItem::Item { icon, checked, .. } => {
                icon.is_some() || (check_side.is_left() && *checked)
            }
            PopupMenuItem::ElementItem { icon, checked, .. } => {
                icon.is_some() || (check_side.is_left() && *checked)
            }
            PopupMenuItem::Submenu { icon, .. } => icon.is_some(),
            _ => false,
        }
    }

    #[inline]
    fn is_checked(&self) -> bool {
        match self {
            PopupMenuItem::Item { checked, .. } => *checked,
            PopupMenuItem::ElementItem { checked, .. } => *checked,
            _ => false,
        }
    }

    fn a11y_label(&self) -> Option<SharedString> {
        match self {
            PopupMenuItem::Item { label, .. }
            | PopupMenuItem::Label(label)
            | PopupMenuItem::Submenu { label, .. } => Some(label.clone()),
            PopupMenuItem::ElementItem {
                accessibility_label,
                ..
            } => accessibility_label.clone(),
            PopupMenuItem::Separator => None,
        }
    }
}

pub struct PopupMenu {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) menu_items: Vec<PopupMenuItem>,
    /// The focus handle of Entity to handle actions.
    pub(crate) action_context: Option<FocusHandle>,
    /// The focus to restore on dismiss. Unlike `action_context`, this does not
    /// change where actions are dispatched: they still bubble from the menu's
    /// own focus path (through the trigger element's ancestors).
    pub(crate) previous_focus_handle: Option<FocusHandle>,
    /// A focus handle on the trigger's dispatch path, so shortcut hints can
    /// resolve against the key contexts the menu's actions bubble through on
    /// the very frame the menu opens. GPUI looks a handle up in the previously
    /// rendered frame, and the trigger was in it when the menu was not yet.
    pub(crate) trigger_focus_handle: Option<FocusHandle>,
    /// The menu's name for assistive technology.
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    selected_index: Option<usize>,
    min_width: Option<Pixels>,
    max_width: Option<Pixels>,
    max_height: Option<Pixels>,
    bounds: Bounds<Pixels>,
    size: Size,
    check_side: Side,
    /// Indexes of the items added as options that can be checked, so an
    /// unchecked one reports its state rather than reading as a command.
    checkable: HashSet<usize>,

    /// The parent menu of this menu, if this is a submenu
    parent_menu: Option<WeakEntity<Self>>,
    scrollable: bool,
    /// Whether a scrollable menu opens scrolled to its checked item, as a
    /// picker opens on its current value. A context menu holds commands, where
    /// a check shows a toggle's state, so it opens on its first item instead,
    /// and so do its submenus.
    opens_on_checked_item: bool,
    /// Frames left to scroll the checked item into view on open. Zero once
    /// done, so the user's scrolling is not overridden afterwards.
    scroll_to_checked_frames: u8,
    /// True until the first draw.
    /// On the first draw, a picker that opens on its checked item highlights it.
    highlights_checked_item: bool,
    /// Whether the menu drops down from a button, as a picker of one value does.
    /// An application that shows a `PopupMenu` itself may use checks as toggles,
    /// where Enter would clear a highlighted one, so nothing is highlighted there.
    is_picker: bool,
    /// Letters that the user typed since the last pause.
    /// The menu highlights the first item that starts with these letters.
    typed_prefix: String,
    /// Clears `typed_prefix` after a pause.
    _type_select_timeout: Option<Task<()>>,
    external_link_icon: bool,
    scroll_handle: ScrollHandle,
    /// Whether this library shows the menu in a popup that no `Positioner`
    /// places, as [`gpui_base::in_popup`] cannot tell that.
    shown_in_popup: bool,
    /// Whether the menu has to stay inside the window, as last rendered. A menu
    /// that is part of the page may be what the window is sized to, and would
    /// shrink with it on every draw.
    limited_by_window: bool,
    /// The height the menu had room for when last drawn, where its layer may
    /// extend beyond the window: only known once it is placed.
    room_height: Option<Pixels>,
    /// The side of its parent menu this submenu is on, as last drawn.
    side: Side,

    /// Paint priority for this menu layer. The top-level menu starts at 1 and
    /// each nested submenu increments it, so deeper levels are always drawn on
    /// top of shallower ones. This fixes background content (e.g. the
    /// underlying list) bleeding through multi-level submenus, which happens
    /// when nested `anchored` popovers share the same paint order.
    ///
    /// The top-level menu relies on its container (e.g. `Popover`,
    /// `ContextMenu`) to `deferred`-draw it, and each submenu is deferred once
    /// in `render_item` with `priority + 1`. Keeping a single deferred layer
    /// per level matters because GPUI caps nested deferred depth (see
    /// `prepaint_deferred_draws`).
    ///
    /// Deferring is also what lets a submenu open from a `scrollable` menu:
    /// GPUI paints a deferred draw at the window level with no inherited
    /// content mask, so the items container's `overflow_y_scroll` clip never
    /// reaches it, while the scroll offset is still baked into its anchor.
    priority: usize,

    _subscriptions: Vec<Subscription>,
}

thread_local! {
    /// The windows with a [`WholeFrame`].
    static WHOLE_FRAMES: RefCell<Vec<WindowId>> = const { RefCell::new(Vec::new()) };
}

/// One frame that draws all of a window, from the request until it is drawn.
///
/// A window has one at a time, so a page that builds its menu anew on every
/// render does not ask for another in the frame it asked for, without end. The
/// callbacks of the window own it: it goes with them when the window closes.
struct WholeFrame(WindowId);

impl WholeFrame {
    fn request(window: &Window) {
        let id = window.window_handle().window_id();
        let is_new = WHOLE_FRAMES.with_borrow_mut(|windows| {
            let is_new = !windows.contains(&id);
            if is_new {
                windows.push(id);
            }
            is_new
        });
        if is_new {
            let frame = Self(id);
            window.on_next_frame(move |window, _| {
                window.refresh();
                window.on_next_frame(move |_, _| drop(frame));
            });
        }
    }
}

impl Drop for WholeFrame {
    fn drop(&mut self) {
        // The thread may be ending, with the list gone before the window.
        let _ = WHOLE_FRAMES.try_with(|windows| windows.borrow_mut().retain(|id| *id != self.0));
    }
}

/// Whether a `Positioner` places the menu that is rendering right now.
///
/// GPUI Fast can draw a menu again without the `Positioner` around it, so there
/// the answer is kept for as long as the menu is drawn at the same path. It is
/// wrong for a menu that moves to the page at that path.
fn placed_in_popup(window: &mut Window) -> bool {
    let placed = gpui_base::in_popup();
    if !cfg!(feature = "gpui-fast") {
        return placed;
    }
    window.with_global_id("placed-in-popup".into(), |id, window| {
        window.with_element_state(id, |kept: Option<bool>, window| {
            // A menu in a sheet is limited anyway and has nothing to find out.
            if kept.is_none() && !placed && !in_sheet(window) {
                // The menu is new here, and may be in a popup that is not drawn
                // with it. Once all of the window is drawn, the menu knows.
                WholeFrame::request(window);
            }
            let placed = placed || kept.unwrap_or(false);
            (placed, placed)
        })
    })
}

impl PopupMenu {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self::with_focus_handle(cx.focus_handle())
    }

    /// A menu focused through `focus_handle` rather than a handle of its own.
    pub(crate) fn with_focus_handle(focus_handle: FocusHandle) -> Self {
        Self {
            focus_handle,
            action_context: None,
            previous_focus_handle: None,
            trigger_focus_handle: None,
            accessibility_label: None,
            accessibility_id: None,
            parent_menu: None,
            menu_items: Vec::new(),
            selected_index: None,
            min_width: None,
            max_width: None,
            max_height: None,
            check_side: Side::Left,
            checkable: HashSet::new(),
            bounds: Bounds::default(),
            scrollable: false,
            opens_on_checked_item: true,
            scroll_to_checked_frames: SCROLL_TO_CHECKED_FRAMES,
            highlights_checked_item: true,
            is_picker: false,
            typed_prefix: String::new(),
            _type_select_timeout: None,
            scroll_handle: ScrollHandle::default(),
            shown_in_popup: false,
            limited_by_window: false,
            room_height: None,
            external_link_icon: true,
            size: Size::default(),
            side: Side::Right,
            priority: gpui_base::POPUP_PRIORITY,
            _subscriptions: vec![],
        }
    }

    pub fn build(
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(Self, &mut Window, &mut Context<PopupMenu>) -> Self,
    ) -> Entity<Self> {
        cx.new(|cx| f(Self::new(cx), window, cx))
    }

    /// Set the focus handle of Entity to handle actions.
    ///
    /// When the menu is dismissed or before an action is triggered, the focus will be returned to this handle.
    ///
    /// Then the action will be dispatched to this handle.
    /// Submenus without their own action context use the nearest parent's
    /// explicit context for actions and shortcut hints.
    pub fn action_context(mut self, handle: FocusHandle) -> Self {
        self.action_context = Some(handle);
        self
    }

    pub(crate) fn set_action_context(
        &mut self,
        action_context: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) {
        self.action_context = action_context.clone();

        for item in &self.menu_items {
            if let PopupMenuItem::Submenu { menu, .. } = item {
                menu.update(cx, |menu, cx| {
                    menu.set_action_context(action_context.clone(), cx);
                });
            }
        }
    }

    /// Set the focus to restore when the menu is dismissed, without changing
    /// where actions are dispatched.
    pub(crate) fn set_previous_focus(
        &mut self,
        handle: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) {
        self.previous_focus_handle = handle.clone();

        for item in &self.menu_items {
            if let PopupMenuItem::Submenu { menu, .. } = item {
                menu.update(cx, |menu, cx| {
                    menu.set_previous_focus(handle.clone(), cx);
                });
            }
        }
    }

    /// Set the focus handle on the trigger's dispatch path that shortcut hints
    /// resolve against, without changing focus or where actions are dispatched.
    pub(crate) fn set_trigger_focus(
        &mut self,
        handle: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) {
        self.trigger_focus_handle = handle.clone();

        for item in &self.menu_items {
            if let PopupMenuItem::Submenu { menu, .. } = item {
                menu.update(cx, |menu, cx| {
                    menu.set_trigger_focus(handle.clone(), cx);
                });
            }
        }
    }

    /// Set the name assistive technology announces for the menu, usually the
    /// label of the control that opens it.
    ///
    /// A submenu is named after its item unless this is set.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set min width of the popup menu, default is 8rem
    pub fn min_w(mut self, width: impl Into<Pixels>) -> Self {
        self.min_width = Some(width.into());
        self
    }

    /// Set max width of the popup menu, default is 31.25rem (500px at the
    /// default 16px rem)
    pub fn max_w(mut self, width: impl Into<Pixels>) -> Self {
        self.max_width = Some(width.into());
        self
    }

    /// Set max height of the popup menu, from where it scrolls. The default for
    /// a [`Self::scrollable`] menu is half the window's height, at most
    /// 28.125rem (450px at the default 16px rem).
    ///
    /// A menu in a popup (a dropdown, a context menu, a submenu, the content of
    /// a popover or of a [`Positioner`]) or in the body of a sheet is also never
    /// taller than the window.
    /// One that is part of the page, or that the application shows with GPUI's
    /// `anchored`, has no such limit; set this on a scrollable one whose window
    /// is sized to fit it.
    pub fn max_h(mut self, height: impl Into<Pixels>) -> Self {
        self.max_height = Some(height.into());
        self
    }

    /// Set whether the menu stops at half the window's height by default and
    /// scrolls from there, see [`Self::max_h`]. A menu with more than 20 items
    /// always does.
    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
        self
    }

    /// Set the side to show check icon, default is `Side::Left`.
    pub fn check_side(mut self, side: Side) -> Self {
        self.check_side = side;
        self
    }

    /// Set the menu to show external link icon, default is true.
    pub fn external_link_icon(mut self, visible: bool) -> Self {
        self.external_link_icon = visible;
        self
    }

    /// Add Menu Item
    pub fn menu(self, label: impl Into<SharedString>, action: Box<dyn Action>) -> Self {
        self.menu_with_disabled(label, action, false)
    }

    /// Add Menu Item with enable state
    pub fn menu_with_enable(
        mut self,
        label: impl Into<SharedString>,
        action: Box<dyn Action>,
        enable: bool,
    ) -> Self {
        self.add_menu_item(label, None, action, !enable, false);
        self
    }

    /// Add Menu Item with disabled state
    pub fn menu_with_disabled(
        mut self,
        label: impl Into<SharedString>,
        action: Box<dyn Action>,
        disabled: bool,
    ) -> Self {
        self.add_menu_item(label, None, action, disabled, false);
        self
    }

    /// Add label
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.menu_items.push(PopupMenuItem::label(label.into()));
        self
    }

    /// Add Menu to open link
    pub fn link(self, label: impl Into<SharedString>, href: impl Into<String>) -> Self {
        self.link_with_disabled(label, href, false)
    }

    /// Add Menu to open link with disabled state
    pub fn link_with_disabled(
        mut self,
        label: impl Into<SharedString>,
        href: impl Into<String>,
        disabled: bool,
    ) -> Self {
        let href = href.into();
        self.menu_items
            .push(PopupMenuItem::link(label, href).disabled(disabled));
        self
    }

    /// Add Menu to open link
    pub fn link_with_icon(
        self,
        label: impl Into<SharedString>,
        icon: impl Into<Icon>,
        href: impl Into<String>,
    ) -> Self {
        self.link_with_icon_and_disabled(label, icon, href, false)
    }

    /// Add Menu to open link with icon and disabled state
    fn link_with_icon_and_disabled(
        mut self,
        label: impl Into<SharedString>,
        icon: impl Into<Icon>,
        href: impl Into<String>,
        disabled: bool,
    ) -> Self {
        let href = href.into();
        self.menu_items.push(
            PopupMenuItem::link(label, href)
                .icon(icon)
                .disabled(disabled),
        );
        self
    }

    /// Add Menu Item with Icon.
    pub fn menu_with_icon(
        self,
        label: impl Into<SharedString>,
        icon: impl Into<Icon>,
        action: Box<dyn Action>,
    ) -> Self {
        self.menu_with_icon_and_disabled(label, icon, action, false)
    }

    /// Add Menu Item with Icon and disabled state
    pub fn menu_with_icon_and_disabled(
        mut self,
        label: impl Into<SharedString>,
        icon: impl Into<Icon>,
        action: Box<dyn Action>,
        disabled: bool,
    ) -> Self {
        self.add_menu_item(label, Some(icon.into()), action, disabled, false);
        self
    }

    /// Add Menu Item with check icon
    pub fn menu_with_check(
        self,
        label: impl Into<SharedString>,
        checked: bool,
        action: Box<dyn Action>,
    ) -> Self {
        self.menu_with_check_and_disabled(label, checked, action, false)
    }

    /// Add Menu Item with check icon and disabled state
    pub fn menu_with_check_and_disabled(
        mut self,
        label: impl Into<SharedString>,
        checked: bool,
        action: Box<dyn Action>,
        disabled: bool,
    ) -> Self {
        self.checkable.insert(self.menu_items.len());
        self.add_menu_item(label, None, action, disabled, checked);
        self
    }

    /// Add Menu Item with custom element render.
    pub fn menu_element<F, E>(self, action: Box<dyn Action>, builder: F) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.menu_element_with_check(false, action, builder)
    }

    /// Add Menu Item with custom element render with disabled state.
    pub fn menu_element_with_disabled<F, E>(
        self,
        action: Box<dyn Action>,
        disabled: bool,
        builder: F,
    ) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.menu_element_with_check_and_disabled(false, action, disabled, builder)
    }

    /// Add Menu Item with custom element render with icon.
    pub fn menu_element_with_icon<F, E>(
        self,
        icon: impl Into<Icon>,
        action: Box<dyn Action>,
        builder: F,
    ) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.menu_element_with_icon_and_disabled(icon, action, false, builder)
    }

    /// Add Menu Item with custom element render with check state
    pub fn menu_element_with_check<F, E>(
        self,
        checked: bool,
        action: Box<dyn Action>,
        builder: F,
    ) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.menu_element_with_check_and_disabled(checked, action, false, builder)
    }

    /// Add Menu Item with custom element render with icon and disabled state
    fn menu_element_with_icon_and_disabled<F, E>(
        mut self,
        icon: impl Into<Icon>,
        action: Box<dyn Action>,
        disabled: bool,
        builder: F,
    ) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.menu_items.push(
            PopupMenuItem::element(builder)
                .action(action)
                .icon(icon)
                .disabled(disabled),
        );
        self
    }

    /// Add Menu Item with custom element render with check state and disabled state
    fn menu_element_with_check_and_disabled<F, E>(
        mut self,
        checked: bool,
        action: Box<dyn Action>,
        disabled: bool,
        builder: F,
    ) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.checkable.insert(self.menu_items.len());
        self.menu_items.push(
            PopupMenuItem::element(builder)
                .action(action)
                .checked(checked)
                .disabled(disabled),
        );
        self
    }

    /// Add a separator Menu Item
    pub fn separator(mut self) -> Self {
        if self.menu_items.is_empty() {
            return self;
        }

        if let Some(PopupMenuItem::Separator) = self.menu_items.last() {
            return self;
        }

        self.menu_items.push(PopupMenuItem::separator());
        self
    }

    /// Add a Submenu
    pub fn submenu(
        self,
        label: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        self.submenu_with_icon(None, label, window, cx, f)
    }

    /// Add a Submenu item with icon
    pub fn submenu_with_icon(
        mut self,
        icon: Option<Icon>,
        label: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        let label = label.into();
        let submenu = PopupMenu::build(window, cx, f);
        let parent_menu = cx.entity().downgrade();
        let parent_priority = self.priority;
        submenu.update(cx, |view, _| {
            view.parent_menu = Some(parent_menu);
            view.priority = parent_priority + 1;
            view.accessibility_label
                .get_or_insert_with(|| label.clone());
        });

        self.menu_items.push(
            PopupMenuItem::submenu(label, submenu).when_some(icon, |this, icon| this.icon(icon)),
        );
        self
    }

    /// Add menu item.
    pub fn item(mut self, item: impl Into<PopupMenuItem>) -> Self {
        let item: PopupMenuItem = item.into();
        self.menu_items.push(item);
        self
    }

    /// Replace all menu items by re-running a builder on this menu, keeping its
    /// identity (focus, parent menu, layer priority).
    ///
    /// For menus whose content arrives asynchronously after the menu is shown,
    /// e.g. swapping a "loading…" placeholder for the loaded items:
    ///
    /// ```ignore
    /// cx.spawn_in(window, async move |menu, cx| {
    ///     let items = fetch_items().await;
    ///     _ = menu.update_in(cx, |menu, window, cx| {
    ///         menu.rebuild(window, cx, |menu, _, _| {
    ///             items.into_iter().fold(menu, |menu, item| {
    ///                 menu.menu(item.label, Box::new(item.action))
    ///             })
    ///         });
    ///     });
    /// })
    /// .detach();
    /// ```
    pub fn rebuild(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(Self, &mut Window, &mut Context<Self>) -> Self,
    ) {
        let mut menu = std::mem::replace(self, Self::new(cx));
        menu.menu_items.clear();
        menu.selected_index = None;
        menu.checkable.clear();
        // The measurements went with the items: let a checked item in the new
        // content be scrolled to, even if the old content spent the frames.
        menu.scroll_to_checked_frames = SCROLL_TO_CHECKED_FRAMES;
        menu.highlights_checked_item = true;
        *self = f(menu, window, cx);
        cx.notify();
    }

    fn add_menu_item(
        &mut self,
        label: impl Into<SharedString>,
        icon: Option<Icon>,
        action: Box<dyn Action>,
        disabled: bool,
        checked: bool,
    ) -> &mut Self {
        self.menu_items.push(
            PopupMenuItem::new(label)
                .when_some(icon, |item, icon| item.icon(icon))
                .disabled(disabled)
                .checked(checked)
                .action(action),
        );
        self
    }

    pub(super) fn with_menu_items<I>(
        mut self,
        items: impl IntoIterator<Item = I>,
        context: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self
    where
        I: Into<OwnedMenuItem>,
    {
        for item in items {
            match item.into() {
                OwnedMenuItem::Action {
                    name,
                    action,
                    checked,
                    disabled,
                    ..
                } => {
                    // Without a context the action runs from this menu, which isn't drawn yet to ask.
                    let handled =
                        context.is_none() || window.is_action_available(action.as_ref(), cx);
                    // Every application menu action has a check state, so an
                    // unchecked one is not known to be an option.
                    self = self.item(
                        PopupMenuItem::new(name)
                            .action(action.boxed_clone())
                            .disabled(disabled || !handled)
                            .checked(checked),
                    )
                }
                OwnedMenuItem::Separator => {
                    self = self.separator();
                }
                OwnedMenuItem::Submenu(submenu) => {
                    let disabled = submenu.disabled;
                    let context = context.clone();
                    self = self.submenu(submenu.name, window, cx, move |menu, window, cx| {
                        menu.with_menu_items(submenu.items.clone(), context.clone(), window, cx)
                    });
                    if let Some(item) = self.menu_items.pop() {
                        self.menu_items.push(item.disabled(disabled));
                    }
                }
                OwnedMenuItem::SystemMenu(_) => {}
            }
        }

        self
    }

    pub(crate) fn active_submenu(&self) -> Option<Entity<PopupMenu>> {
        if let Some(ix) = self.selected_index {
            if let Some(item) = self.menu_items.get(ix) {
                return match item {
                    PopupMenuItem::Submenu { menu, .. } => Some(menu.clone()),
                    _ => None,
                };
            }
        }

        None
    }

    pub fn is_empty(&self) -> bool {
        self.menu_items.is_empty()
    }

    /// Whether any item can be chosen, which separators, labels and disabled
    /// items cannot.
    pub(crate) fn has_enabled_items(&self) -> bool {
        self.menu_items.iter().any(PopupMenuItem::is_clickable)
    }

    fn clickable_menu_items(&self) -> impl Iterator<Item = (usize, &PopupMenuItem)> {
        self.menu_items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.is_clickable())
    }

    fn on_click(
        &mut self,
        ix: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.prevent_default();
        self.selected_index = Some(ix);
        self.activate(event, window, cx);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(&ClickEvent::default(), window, cx);
    }

    fn activate(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected_index {
            Some(index) => {
                let item = self.menu_items.get(index);
                if !item.is_some_and(PopupMenuItem::is_clickable) {
                    return;
                }
                match item {
                    Some(PopupMenuItem::Item {
                        handler, action, ..
                    }) => {
                        if let Some(handler) = handler {
                            handler(event, window, cx);
                        } else if let Some(action) = action.as_ref() {
                            self.dispatch_confirm_action(action, window, cx);
                        }

                        self.dismiss(&Cancel, window, cx)
                    }
                    Some(PopupMenuItem::ElementItem {
                        handler, action, ..
                    }) => {
                        if let Some(handler) = handler {
                            handler(event, window, cx);
                        } else if let Some(action) = action.as_ref() {
                            self.dispatch_confirm_action(action, window, cx);
                        }
                        self.dismiss(&Cancel, window, cx)
                    }
                    Some(PopupMenuItem::Submenu {
                        disabled: false, ..
                    }) => {
                        self._select_submenu(window, cx);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn dispatch_confirm_action(
        &self,
        action: &Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(context) = self.resolved_action_context(cx) {
            context.focus(window, cx);
        }

        window.dispatch_action(action.boxed_clone(), cx);
    }

    fn resolved_action_context(&self, cx: &App) -> Option<FocusHandle> {
        self.action_context.clone().or_else(|| {
            let parent = self.parent_menu.as_ref()?.upgrade()?;
            parent.read(cx).resolved_action_context(cx)
        })
    }

    fn set_selected_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.selected_index != Some(ix) {
            self.selected_index = Some(ix);
            self.scroll_handle.scroll_to_item(ix);
            cx.notify();
        }
    }

    /// Set whether a scrollable menu opens on its checked item (the default)
    /// or on its first item. Menus of commands, such as a context menu, pass
    /// `false`: their checks show toggles rather than a current value. Their
    /// submenus follow when the menu is drawn.
    pub(crate) fn set_opens_on_checked_item(&mut self, opens_on_checked_item: bool) {
        self.opens_on_checked_item = opens_on_checked_item;
    }

    /// Set that the menu drops down from a button, so it opens with its checked
    /// item highlighted. Its submenus follow when the menu is drawn.
    pub(crate) fn set_picker(&mut self) {
        self.is_picker = true;
    }

    /// Scroll a menu that overflows once, as it opens, so its checked item is the
    /// first one in view, the way a native picker opens on its current value.
    /// A menu that does not open on its checked item is left at the top.
    ///
    /// `ScrollHandle::scroll_to_top_of_item` is not used: it measures the item
    /// against the container bounds recorded on the previous frame, which a
    /// just-opened `anchored` menu does not have at its final position yet, so
    /// it would land off by the distance the menu moved. The offset here is
    /// the distance between the first item and the checked one, measured in
    /// the same frame, so it does not depend on where the container is. Items
    /// are measured on the first prepaint, so until then this asks for another
    /// frame, up to `SCROLL_TO_CHECKED_FRAMES` times.
    fn scroll_to_checked_item(&mut self, cx: &mut Context<Self>) {
        if !self.opens_on_checked_item || self.scroll_to_checked_frames == 0 {
            return;
        }

        // Only a trailing separator is not rendered, so an item's index is
        // also its index among the scroll container's children.
        let checked_ix = self.menu_items.iter().position(|item| item.is_checked());
        let Some(ix) = checked_ix.filter(|ix| *ix > 0) else {
            self.scroll_to_checked_frames = 0;
            return;
        };

        match (
            self.scroll_handle.bounds_for_item(0),
            self.scroll_handle.bounds_for_item(ix),
        ) {
            (Some(first), Some(checked)) => {
                self.scroll_to_checked_frames = 0;
                let mut offset = self.scroll_handle.offset();
                offset.y = first.top() - checked.top();
                self.scroll_handle.set_offset(offset);
            }
            _ => {
                self.scroll_to_checked_frames -= 1;
                cx.notify();
            }
        }
    }

    /// Mark the menu as shown in a popup, for one that no `Positioner` places.
    pub(crate) fn set_shown_in_popup(&mut self) {
        self.shown_in_popup = true;
    }

    /// The tallest the menu may be, or `None` if nothing limits it or that is
    /// not known yet: a menu shown beyond the window learns its room as it is
    /// drawn.
    fn height_limit(&self, window: &Window, cx: &App) -> Option<Pixels> {
        let room = if !self.limited_by_window {
            None
        } else if extends_beyond_window(cx) {
            self.room_height
        } else {
            Some(window_frame_bounds(window).size.height)
        };
        let room = room.map(|room| self.height_in(room));
        let preferred = self.max_height.or_else(|| {
            self.scrollable.then(|| {
                let window_half_height = window.window_bounds().get_bounds().size.height * 0.5;
                window_half_height.min(rems(28.125).to_pixels(window.rem_size()))
            })
        });
        match (preferred, room) {
            (Some(preferred), Some(room)) => Some(preferred.min(room)),
            (preferred, room) => preferred.or(room),
        }
    }

    /// The height `room` leaves the menu between the margins its popup keeps.
    fn height_in(&self, room: Pixels) -> Pixels {
        let margin = if self.parent_menu.is_some() {
            SUBMENU_WINDOW_MARGIN
        } else {
            WINDOW_MARGIN
        };
        (room - margin * 2.).max(px(0.))
    }

    /// Record the room the menu was drawn in. Whether it has to be drawn again,
    /// because it was laid out for another height than the room gives it.
    fn update_room_height(&mut self, room: Pixels) -> bool {
        let previous = self.room_height.replace(room);
        if previous == Some(room) {
            return false;
        }
        let content = self.bounds.size.height + self.scroll_handle.max_offset().y;
        let resizes = content > self.height_in(previous.map_or(room, |it| it.min(room)));
        if resizes && previous.is_none() {
            // It may overflow only now, so its checked item is still to be
            // scrolled to.
            self.scroll_to_checked_frames = SCROLL_TO_CHECKED_FRAMES;
        }
        resizes
    }

    /// Highlight the checked item as a picker opens,
    /// so the arrow keys move from the current value.
    fn highlight_checked_item(&mut self) {
        if !std::mem::take(&mut self.highlights_checked_item)
            || !self.opens_on_checked_item
            || !self.is_picker
        {
            return;
        }

        if self.selected_index.is_none() {
            self.selected_index = self.menu_items.iter().position(|item| item.is_checked());
        }
    }

    /// Highlight the first enabled item whose label starts with
    /// the letters typed since the last pause.
    /// Typing the same letter again moves to the next item that starts with it.
    /// A space before any letters activates the highlighted item.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return;
        }

        let Some(text) = event.keystroke.key_char.as_deref() else {
            return;
        };

        // A space after letters is part of the label, i.e. "New York".
        if text == " " && self.typed_prefix.is_empty() {
            if self.selected_index.is_some() {
                cx.stop_propagation();
                self.activate(&ClickEvent::default(), window, cx);
            }

            return;
        }

        if text.chars().any(char::is_control)
            || (self.typed_prefix.is_empty() && text.trim().is_empty())
        {
            return;
        }

        self.typed_prefix.push_str(&text.to_lowercase());
        self._type_select_timeout = Some(cx.spawn(async move |menu, cx| {
            cx.background_executor().timer(TYPE_SELECT_TIMEOUT).await;
            menu.update(cx, |menu, _| menu.typed_prefix.clear()).ok();
        }));

        let mut letters = self.typed_prefix.chars();
        let first = letters.next();
        let repeats_one_letter =
            self.typed_prefix.chars().count() > 1 && letters.all(|c| Some(c) == first);
        let (prefix, after_selected) = if repeats_one_letter {
            (first.map(String::from).unwrap_or_default(), true)
        } else {
            (self.typed_prefix.clone(), false)
        };

        let count = self.menu_items.len();
        let start = match (after_selected, self.selected_index) {
            (true, Some(ix)) => ix + 1,
            _ => 0,
        };

        let found = (0..count)
            .map(|offset| (start + offset) % count)
            .find(|&ix| match &self.menu_items[ix] {
                PopupMenuItem::Item {
                    label,
                    disabled: false,
                    ..
                }
                | PopupMenuItem::ElementItem {
                    accessibility_label: Some(label),
                    disabled: false,
                    ..
                }
                | PopupMenuItem::Submenu {
                    label,
                    disabled: false,
                    ..
                } => label.trim_start().to_lowercase().starts_with(&prefix),
                _ => false,
            });

        if let Some(ix) = found {
            self.set_selected_index(ix, cx);
            cx.stop_propagation();
        }
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let ix = self.selected_index.unwrap_or(0);

        if let Some((prev_ix, _)) = self
            .menu_items
            .iter()
            .enumerate()
            .rev()
            .find(|(i, item)| *i < ix && item.is_clickable())
        {
            self.set_selected_index(prev_ix, cx);
            return;
        }

        let last_clickable_ix = self.clickable_menu_items().last().map(|(ix, _)| ix);
        if let Some(ix) = last_clickable_ix {
            self.set_selected_index(ix, cx);
        }
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(ix) = self.selected_index else {
            let first_clickable_ix = self.clickable_menu_items().next().map(|(ix, _)| ix);
            if let Some(ix) = first_clickable_ix {
                self.set_selected_index(ix, cx);
            }
            return;
        };

        if let Some((next_ix, _)) = self
            .menu_items
            .iter()
            .enumerate()
            .find(|(i, item)| *i > ix && item.is_clickable())
        {
            self.set_selected_index(next_ix, cx);
            return;
        }

        let first_clickable_ix = self.clickable_menu_items().next().map(|(ix, _)| ix);
        if let Some(ix) = first_clickable_ix {
            self.set_selected_index(ix, cx);
        }
    }

    /// Home: the first item that can be chosen, as in native menus.
    fn select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let first = self.clickable_menu_items().next().map(|(ix, _)| ix);
        if let Some(ix) = first {
            self.set_selected_index(ix, cx);
        }
    }

    /// End: the last item that can be chosen.
    fn select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let last = self.clickable_menu_items().last().map(|(ix, _)| ix);
        if let Some(ix) = last {
            self.set_selected_index(ix, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let handled = if self.submenu_side(cx).is_right() {
            self._unselect_submenu(window, cx)
        } else {
            self._select_submenu(window, cx)
        };

        if self.parent_side().is_left() {
            self._focus_parent_menu(window, cx);
        }

        if handled {
            return;
        }

        // For parent AppMenuBar to handle.
        if self.parent_menu.is_none() {
            cx.propagate();
        }
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let handled = if self.submenu_side(cx).is_right() {
            self._select_submenu(window, cx)
        } else {
            self._unselect_submenu(window, cx)
        };

        if self.parent_side().is_right() {
            self._focus_parent_menu(window, cx);
        }

        if handled {
            return;
        }

        // For parent AppMenuBar to handle.
        if self.parent_menu.is_none() {
            cx.propagate();
        }
    }

    fn _select_submenu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(active_submenu) = self.active_submenu() {
            // Focus the submenu, so that can be handle the action.
            active_submenu.update(cx, |view, cx| {
                let first_clickable_ix = view.clickable_menu_items().next().map(|(ix, _)| ix);
                if let Some(ix) = first_clickable_ix {
                    view.set_selected_index(ix, cx);
                } else {
                    view.selected_index = None;
                    cx.notify();
                }
                view.focus_handle.focus(window, cx);
            });
            cx.notify();
            return true;
        }

        return false;
    }

    /// Returns whether an item of the submenu was selected. A submenu that only
    /// shows beside its item leaves the key to others.
    fn _unselect_submenu(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(active_submenu) = self.active_submenu() else {
            return false;
        };
        active_submenu.update(cx, |view, cx| {
            cx.notify();
            view.selected_index.take().is_some()
        })
    }

    fn _focus_parent_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.parent_menu.as_ref() else {
            return;
        };
        let Some(parent) = parent.upgrade() else {
            return;
        };

        self.selected_index = None;
        parent.update(cx, |view, cx| {
            view.focus_handle.focus(window, cx);
            cx.notify();
        });
    }

    /// The side of this submenu its parent menu is on.
    fn parent_side(&self) -> Side {
        if self.parent_menu.is_some() && self.side.is_left() {
            Side::Right
        } else {
            Side::Left
        }
    }

    /// The side of this menu its open submenu is on.
    fn submenu_side(&self, cx: &App) -> Side {
        self.active_submenu()
            .map_or(Side::Right, |menu| menu.read(cx).side)
    }

    /// Dismiss the menu and the entire parent chain.
    ///
    /// The submenu is closed together with its parent, same as macOS menus.
    fn dismiss(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_index = None;
        cx.emit(DismissEvent);

        // Focus back to the previous focused handle, unless the item's click
        // handler has already moved focus elsewhere (e.g. opened a dialog and
        // focused its input) -- stealing focus back would break that.
        let focus_moved_away =
            window.focused(cx).is_some() && !self.focus_handle.contains_focused(window, cx);
        if !focus_moved_away {
            if let Some(handle) = self
                .previous_focus_handle
                .as_ref()
                .or(self.action_context.as_ref())
            {
                window.focus(handle, cx);
            }
        }

        let Some(parent_menu) = self.parent_menu.clone() else {
            return;
        };

        // Dismiss parent menu, when this menu is dismissed
        _ = parent_menu.update(cx, |view, cx| {
            view.dismiss(&Cancel, window, cx);
        });
    }

    fn handle_dismiss(
        &mut self,
        position: &Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Do not dismiss, if click inside the parent menu
        if let Some(parent) = self.parent_menu.as_ref() {
            if let Some(parent) = parent.upgrade() {
                if parent.read(cx).bounds.contains(position) {
                    return;
                }
            }
        }

        // Do not dismiss, if there have an active submenu, the click may be
        // inside the submenu, let the submenu to handle it.
        //
        // Otherwise the submenu will be dismissed before its item's `on_click`.
        if self.active_submenu().is_some() {
            return;
        }

        self.dismiss(&Cancel, window, cx);
    }

    fn on_mouse_down_out(
        &mut self,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_dismiss(&e.position, window, cx);
    }

    fn render_key_binding(
        &self,
        action: Option<Box<dyn Action>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Kbd> {
        let action = action?;

        // Each handle names a dispatch path GPUI can resolve in the previously
        // rendered frame: the explicit action target, the trigger the menu
        // opened from (already rendered when the menu first draws), the focus
        // the menu interrupted, then the menu's own path once it has been
        // rendered. A binding registered without a key context applies on
        // every path, so it is the last resort rather than the window's
        // leftover context stack, which only holds the path of whatever
        // element happened to paint last.
        let action_context = self.resolved_action_context(cx);
        [
            action_context.as_ref(),
            self.trigger_focus_handle.as_ref(),
            self.previous_focus_handle.as_ref(),
            Some(&self.focus_handle),
        ]
        .into_iter()
        .flatten()
        .find_map(|handle| Kbd::binding_for_action_in(action.as_ref(), handle, window))
        .or_else(|| Kbd::global_binding_for_action(action.as_ref(), window))
        .map(|this| {
            this.p_0()
                .flex_nowrap()
                .border_0()
                .bg(gpui::transparent_white())
        })
    }

    fn render_icon(
        has_icon: bool,
        checked: bool,
        icon: Option<Icon>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !has_icon {
            return None;
        }

        let icon = if let Some(icon) = icon {
            icon
        } else if checked {
            Icon::new(IconName::Check)
        } else {
            Icon::empty()
        };

        Some(item_icon(icon))
    }

    fn render_item(
        &self,
        ix: usize,
        item: &PopupMenuItem,
        options: RenderOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> MenuItemElement {
        let has_left_icon = options.has_left_icon;
        let is_left_check = options.check_side.is_left() && item.is_checked();
        let right_check_icon = if options.check_side.is_right() && item.is_checked() {
            Some(Icon::new(IconName::Check).xsmall())
        } else {
            None
        };

        let selected = self.selected_index == Some(ix);
        const INNER_PADDING: Rems = rems(0.5);

        let is_submenu = matches!(item, PopupMenuItem::Submenu { .. });
        let clickable = item.is_clickable();

        let item_height = match self.size {
            Size::Small => rems(1.25),
            _ => rems(1.625),
        };

        let this = MenuItemElement::new(ix)
            .relative()
            .text_sm()
            .py_0()
            .px(INNER_PADDING)
            .rounded(options.radius)
            .items_center()
            .selected(selected)
            .on_hover(cx.listener(move |this, hovered, window, cx| {
                // A disabled row is not an interaction target: selecting it
                // would open its submenu and let the arrow keys enter it.
                if *hovered && clickable {
                    // Pointing elsewhere closes the open submenu; take back
                    // the focus the keyboard may have moved into it.
                    if this.selected_index != Some(ix)
                        && this.active_submenu().is_some_and(|submenu| {
                            submenu.focus_handle(cx).contains_focused(window, cx)
                        })
                    {
                        this.focus_handle.focus(window, cx);
                    }
                    this.selected_index = Some(ix);
                } else if *hovered {
                    // Pointing at a row that cannot be chosen leaves no row
                    // selected, so Enter cannot activate a row the pointer
                    // has left.
                    if this.active_submenu().is_some_and(|submenu| {
                        submenu.focus_handle(cx).contains_focused(window, cx)
                    }) {
                        this.focus_handle.focus(window, cx);
                    }
                    this.selected_index = None;
                } else if !is_submenu
                    && this.selected_index == Some(ix)
                    // A key press ends hover under a still pointer; keep the
                    // highlight so the next arrow key moves on from this item.
                    && !window.last_input_was_keyboard()
                {
                    // TODO: Better handle the submenu unselection when hover out
                    this.selected_index = None;
                }

                cx.notify();
            }))
            .when_some(item.a11y_label(), |this, label| this.aria_label(label))
            .checked(
                (item.is_checked() || self.checkable.contains(&ix)).then(|| item.is_checked()),
            );

        match item {
            // A 2px row drawing a 1px line along its bottom. Square, so the
            // line does not depend on the menu radius: a border as tall as its
            // row is drawn whole without rounded corners, and only its lower
            // half with them. A scroll container shrinks rows that allow it.
            PopupMenuItem::Separator => this
                .presentational()
                .h(px(2.))
                .flex_shrink_0()
                .p_0()
                .my_0p5()
                .mx_neg_1()
                .rounded_none()
                .border_b_1()
                .border_color(cx.theme().border)
                .disabled(true),
            PopupMenuItem::Label(label) => {
                this.presentational().disabled(true).cursor_default().child(
                    h_flex()
                        .flex_row_dir(cx)
                        .cursor_default()
                        .items_center()
                        .gap_x_1()
                        .children(Self::render_icon(has_left_icon, false, None, window, cx))
                        .child(div().flex_1().child(label.clone())),
                )
            }
            PopupMenuItem::ElementItem {
                render,
                icon,
                disabled,
                action,
                ..
            } => {
                // The custom element is the item content; the row around it is
                // still a menu item, so it shows its action shortcut like one.
                let action = action.as_ref().map(|action| action.boxed_clone());
                let key = self.render_key_binding(action, window, cx);
                this.when(!disabled, |this| {
                    this.on_click(cx.listener(move |this, event, window, cx| {
                        this.on_click(ix, event, window, cx)
                    }))
                })
                .disabled(*disabled)
                .child(
                    h_flex()
                        .flex_row_dir(cx)
                        .flex_1()
                        .min_w(px(0.))
                        .min_h(item_height)
                        .items_center()
                        .gap_x_1()
                        .children(Self::render_icon(
                            has_left_icon,
                            is_left_check,
                            icon.clone(),
                            window,
                            cx,
                        ))
                        .child((render)(window, cx))
                        .children(right_check_icon.map(|icon| icon.ms(rems(0.75), cx))),
                )
                .children(key)
            }
            PopupMenuItem::Item {
                icon,
                label,
                action,
                disabled,
                is_link,
                danger,
                ..
            } => {
                let show_link_icon = *is_link && self.external_link_icon;
                let action = action.as_ref().map(|action| action.boxed_clone());
                let key = self.render_key_binding(action, window, cx);
                let danger_text = danger_text_color(*danger, *disabled, cx.theme());
                let icon = icon.clone().map(|icon| match danger_text {
                    Some(color) => icon.text_color(color),
                    None => icon,
                });

                this.when(!disabled, |this| {
                    this.on_click(cx.listener(move |this, event, window, cx| {
                        this.on_click(ix, event, window, cx)
                    }))
                })
                .disabled(*disabled)
                .danger(*danger)
                .h(item_height)
                .gap_x_1()
                .children(Self::render_icon(
                    has_left_icon,
                    is_left_check,
                    icon,
                    window,
                    cx,
                ))
                .child(
                    h_flex()
                        .flex_row_dir(cx)
                        .flex_1()
                        .min_w(px(0.))
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .when(!show_link_icon, |this| {
                            this.child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label.clone()),
                            )
                        })
                        .children(right_check_icon)
                        .when(show_link_icon, |this| {
                            this.child(
                                h_flex()
                                    .flex_row_dir(cx)
                                    .flex_1()
                                    .min_w(px(0.))
                                    .justify_between()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(label.clone()),
                                    )
                                    .child(
                                        Icon::new(IconName::ExternalLink)
                                            .xsmall()
                                            .flex_shrink_0()
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                        })
                        .children(key),
                )
            }
            PopupMenuItem::Submenu {
                icon,
                label,
                menu,
                disabled,
            } => this
                .when(!disabled, |this| {
                    this.on_click(cx.listener(move |this, event, window, cx| {
                        this.on_click(ix, event, window, cx)
                    }))
                })
                .selected(selected)
                .disabled(*disabled)
                .items_start()
                .child(
                    h_flex()
                        .flex_row_dir(cx)
                        .min_h(item_height)
                        .size_full()
                        .items_center()
                        .gap_x_1()
                        .children(Self::render_icon(
                            has_left_icon,
                            false,
                            icon.clone(),
                            window,
                            cx,
                        ))
                        .child(
                            h_flex()
                                .flex_row_dir(cx)
                                .flex_1()
                                .min_w(px(0.))
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .when(cfg!(test), |this| {
                                    this.debug_selector(|| "submenu-label".into())
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(label.clone()),
                                )
                                .child(
                                    Icon::new(if LayoutDirection::global(cx).is_rtl() {
                                        IconName::ChevronLeft
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .xsmall()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().muted_foreground),
                                ),
                        ),
                )
                .when(selected, |this| {
                    let menu = menu.clone();
                    let priority = gpui_base::layer_priority(self.priority + 1);
                    let (corner, anchor) = submenu_attachment(LayoutDirection::global(cx).is_rtl());
                    // Built once the item is placed and attached to it, with no
                    // offset: a platform that places popups itself flips it
                    // around the item, onto the menu's other side.
                    this.child(
                        canvas(
                            move |item, window, cx| {
                                let target = submenu_target(item, window.rem_size());
                                let menu = div().id("submenu").test_support().occlude().child(menu);
                                let avoid_shadow =
                                    popup_must_avoid_shadow(extends_beyond_window(cx), window);
                                let submenu = if avoid_shadow {
                                    let placement = if LayoutDirection::global(cx).is_rtl() {
                                        Placement::Left
                                    } else {
                                        Placement::Right
                                    };
                                    Positioner::side(target)
                                        .placement(placement)
                                        .align(Align::Start)
                                        .margin(SUBMENU_WINDOW_MARGIN)
                                        .child(menu)
                                        .into_any_element()
                                } else {
                                    anchored()
                                        .attach(target, corner)
                                        .anchor(anchor)
                                        .snap_to_window_with_margin(Edges::all(
                                            SUBMENU_WINDOW_MARGIN,
                                        ))
                                        .child(menu)
                                        .into_any_element()
                                };
                                let mut submenu = deferred(submenu)
                                    .with_priority(priority)
                                    .extend_beyond_window(cx)
                                    .into_any_element();
                                submenu.prepaint_as_root(
                                    item.origin,
                                    AvailableSpace::min_size(),
                                    window,
                                    cx,
                                );
                                submenu
                            },
                            |_, mut submenu, window, cx| submenu.paint(window, cx),
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                }),
        }
    }
}

impl FluentBuilder for PopupMenu {}
impl EventEmitter<DismissEvent> for PopupMenu {}
impl Focusable for PopupMenu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[derive(Clone, Copy)]
struct RenderOptions {
    has_left_icon: bool,
    check_side: Side,
    radius: Pixels,
}

fn danger_text_color(danger: bool, disabled: bool, theme: &crate::Theme) -> Option<gpui::Hsla> {
    danger.then(|| {
        if disabled {
            theme.muted_foreground
        } else {
            theme.danger
        }
    })
}

impl Render for PopupMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Menus assembled item by item (a dropdown's, say) never pass through
        // `with_menu_items`, so they stayed non-scrollable however long they
        // grew: no height cap, no scroll container, and trailing items ran off
        // the window with no way to reach them. Decided here, on every render,
        // so every way of filling a menu is covered.
        if self.menu_items.len() > SCROLLABLE_ITEM_COUNT {
            self.scrollable = true;
        }

        // Submenus attached via the public `item()` + `PopupMenuItem::submenu()`
        // path (from contexts that only have the menu value, e.g. a table
        // delegate's `context_menu`) have no parent wired at construction time.
        // Wire them here so the dismiss chain, click-outside checks, keyboard
        // navigation and their accessible name treat them the same as
        // `submenu()`-built children.
        let parent = cx.entity().downgrade();
        let parent_priority = self.priority;
        let opens_on_checked_item = self.opens_on_checked_item;
        let is_picker = self.is_picker;
        for item in &self.menu_items {
            if let PopupMenuItem::Submenu { label, menu, .. } = item {
                // A submenu of a menu that opens on its first item, such as a
                // context menu's, opens on its first item too.
                if !opens_on_checked_item && menu.read(cx).opens_on_checked_item {
                    menu.update(cx, |menu, _| menu.opens_on_checked_item = false);
                }
                if is_picker && !menu.read(cx).is_picker {
                    menu.update(cx, |menu, _| menu.set_picker());
                }
                if menu.read(cx).parent_menu.is_none() {
                    menu.update(cx, |menu, _| {
                        menu.parent_menu = Some(parent.clone());
                        menu.priority = parent_priority + 1;
                        menu.accessibility_label
                            .get_or_insert_with(|| label.clone());
                    });
                }
            }
        }

        self.highlight_checked_item();
        self.scroll_to_checked_item(cx);

        let view = cx.entity();
        let items_count = self.menu_items.len();
        // Separators and group labels stay out of the accessibility tree, so
        // the items are numbered without them.
        let set_size = self
            .menu_items
            .iter()
            .filter(|item| item.is_menu_item())
            .count();
        let mut position = 0;

        self.limited_by_window = self.shown_in_popup
            || self.parent_menu.is_some()
            || placed_in_popup(window)
            || in_sheet(window);
        if !self.limited_by_window {
            // Measured again in the next popup, which may have other room.
            self.room_height = None;
        }
        let height_limit = self.height_limit(window, cx);

        let has_left_icon = self
            .menu_items
            .iter()
            .any(|item| item.has_left_icon(self.check_side));

        let options = RenderOptions {
            has_left_icon,
            check_side: self.check_side,
            // Rows sit the items list's `p_1` inside the popup's corners.
            radius: concentric_radius(cx.theme().radius, rems(0.25).to_pixels(window.rem_size())),
        };

        v_flex()
            .id("popup-menu")
            .test_support()
            .role(Role::Menu)
            .when_some(self.accessibility_label.clone(), |this, label| {
                this.aria_label(label)
            })
            .when_some(self.accessibility_id.clone(), |this, id| {
                this.accessibility_id(id)
            })
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::dismiss))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down_out(cx.listener(Self::on_mouse_down_out))
            .popover_style(cx)
            .text_color(cx.theme().popover_foreground)
            .relative()
            .occlude()
            .child(
                v_flex()
                    .id("items")
                    .p_1()
                    .gap_y_0p5()
                    .min_w(rems(8.))
                    .when_some(self.min_width, |this, min_width| this.min_w(min_width))
                    .map(|this| match self.max_width {
                        Some(max_width) => this.max_w(max_width),
                        None => this.max_w(rems(31.25)),
                    })
                    .when_some(height_limit, |this, height| this.max_h(height))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .children(
                        self.menu_items
                            .iter()
                            .enumerate()
                            // Ignore last separator
                            .filter(|(ix, item)| !(*ix + 1 == items_count && item.is_separator()))
                            .map(|(ix, item)| {
                                let is_menu_item = item.is_menu_item();
                                if is_menu_item {
                                    position += 1;
                                }
                                self.render_item(ix, item, options, window, cx)
                                    // Overflowing rows scroll, not shrink.
                                    .flex_shrink_0()
                                    .when(is_menu_item, |this| {
                                        this.position_in_set(position, set_size)
                                    })
                            }),
                    ),
            )
            // Measure on this element, not on the scrolling `items` container:
            // the probe is a full-size absolute child, which would count as
            // scrollable content there and, with the container's padding added
            // on top, leave a menu that fits scrollable by that padding.
            .on_prepaint(move |bounds, window, cx| {
                let resizes = view.update(cx, |menu, cx| {
                    menu.bounds = bounds;
                    if let Some(parent) = menu.parent_menu.as_ref().and_then(|p| p.upgrade()) {
                        menu.side = side_of(bounds, parent.read(cx).bounds);
                    }
                    menu.limited_by_window
                        && extends_beyond_window(cx)
                        && menu.update_room_height(popup_room_height(window))
                });
                if resizes {
                    let view = view.downgrade();
                    window.on_next_frame(move |_, cx| {
                        view.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            })
            .vertical_scrollbar(&self.scroll_handle)
    }
}

/// The corner of its item a submenu is attached at and its own corner put
/// there: on the item's end side, which `anchored` flips where it does not fit.
fn submenu_attachment(rtl: bool) -> (Anchor, Anchor) {
    if rtl {
        (Anchor::TopLeft, Anchor::TopRight)
    } else {
        (Anchor::TopRight, Anchor::TopLeft)
    }
}

/// What a submenu is attached to: its item, grown by the menu's padding and
/// the gap to the submenu across, and by the submenu's padding up, so that its
/// first item lines up with this one on either side.
fn submenu_target(item: Bounds<Pixels>, rem_size: Pixels) -> Bounds<Pixels> {
    let across = rems(0.5).to_pixels(rem_size);
    let up = rems(0.25).to_pixels(rem_size);
    item.extend(Edges {
        top: up,
        right: across,
        bottom: up,
        left: across,
    })
}

/// The side of `parent` a submenu drawn at `bounds` is on.
fn side_of(bounds: Bounds<Pixels>, parent: Bounds<Pixels>) -> Side {
    if bounds.center().x < parent.center().x {
        Side::Left
    } else {
        Side::Right
    }
}

/// An item's icon at the size it was given, or the menu's small one.
fn item_icon(icon: Icon) -> Icon {
    if icon.has_size() { icon } else { icon.xsmall() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::actions;

    actions!(popup_menu_test, [CheckItem]);
    actions!(
        popup_menu_test_element_shortcut,
        [PlainAction, ElementAction]
    );
    const ELEMENT_SHORTCUT_CONTEXT: &str = "popup_menu_test_element_shortcut";

    #[test]
    fn an_item_icon_keeps_the_size_it_was_given() {
        let given = Icon::new(IconName::Search).with_size(Size::Medium);
        assert!(item_icon(given.clone()).same_layout(&given));

        let styled = Icon::new(IconName::Search).size_5();
        assert!(item_icon(styled.clone()).same_layout(&styled));

        let unsized_icon = Icon::new(IconName::Search);
        assert!(item_icon(unsized_icon).same_layout(&Icon::new(IconName::Search).xsmall()));
    }

    #[gpui::test]
    fn custom_menu_item_preserves_mouse_event(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, MouseUpEvent};
        use std::cell::RefCell;

        cx.update(crate::init);
        let events = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let events = events.clone();
            move |_, cx| {
                PopupMenu::new(cx).item(
                    PopupMenuItem::element(|_, _| {
                        div()
                            .debug_selector(|| "custom-menu-content".into())
                            .w(px(100.))
                            .h(px(20.))
                            .child("Custom")
                    })
                    .on_click(move |event, _, _| events.borrow_mut().push(event.clone())),
                )
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let position = cx.debug_bounds("custom-menu-content").unwrap().center();
        let modifiers = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_down(position, MouseButton::Left, modifiers);
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers,
            click_count: 2,
        });
        cx.run_until_parked();
        let events = events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].mouse_position(), Some(position));
        assert_eq!(events[0].modifiers(), modifiers);
        let ClickEvent::Mouse(event) = &events[0] else {
            panic!("expected the original mouse click");
        };
        assert_eq!(event.up.click_count, 2);
    }

    #[gpui::test]
    fn home_and_end_select_the_first_and_last_items_that_can_be_chosen(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(crate::init);
        let (menu, cx) = cx.add_window_view(|window, cx| {
            let menu = PopupMenu::new(cx)
                .label("Recent")
                .item(PopupMenuItem::new("Off").disabled(true))
                .menu("Open", Box::new(CheckItem))
                .separator()
                .menu("Save", Box::new(CheckItem))
                .menu("Close", Box::new(CheckItem))
                .item(PopupMenuItem::new("Quit").disabled(true))
                .separator();
            menu.focus_handle.focus(window, cx);
            menu
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let selected = |cx: &mut gpui::VisualTestContext| {
            cx.read(|cx| {
                let menu = menu.read(cx);
                menu.selected_index
                    .and_then(|ix| menu.menu_items[ix].a11y_label())
            })
        };

        cx.simulate_keystrokes("end");
        assert_eq!(selected(cx), Some("Close".into()));
        cx.simulate_keystrokes("home");
        assert_eq!(selected(cx), Some("Open".into()));
        cx.simulate_keystrokes("down end");
        assert_eq!(selected(cx), Some("Close".into()));
    }

    #[gpui::test]
    fn popup_menu_item_a11y_label_uses_visible_label(cx: &mut gpui::TestAppContext) {
        let submenu = cx.update(|cx| cx.new(|cx| PopupMenu::new(cx)));

        assert_eq!(PopupMenuItem::new("Open").a11y_label(), Some("Open".into()));
        assert_eq!(
            PopupMenuItem::link("Docs", "https://example.com").a11y_label(),
            Some("Docs".into())
        );
        assert_eq!(
            PopupMenuItem::label("Recent files").a11y_label(),
            Some("Recent files".into())
        );
        assert_eq!(
            PopupMenuItem::submenu("More", submenu).a11y_label(),
            Some("More".into())
        );
        assert_eq!(PopupMenuItem::separator().a11y_label(), None);
        assert_eq!(PopupMenuItem::element(|_, _| div()).a11y_label(), None);
        assert_eq!(
            PopupMenuItem::element(|_, _| div())
                .accessibility_label("Custom")
                .a11y_label(),
            Some("Custom".into())
        );
    }

    #[gpui::test]
    fn only_actionable_rows_are_menu_items(cx: &mut gpui::TestAppContext) {
        let submenu = cx.update(|cx| cx.new(|cx| PopupMenu::new(cx)));

        assert!(PopupMenuItem::new("Fast").is_menu_item());
        assert!(PopupMenuItem::new("Off").disabled(true).is_menu_item());
        assert!(PopupMenuItem::submenu("More", submenu).is_menu_item());
        assert!(PopupMenuItem::element(|_, _| div()).is_menu_item());
        assert!(!PopupMenuItem::label("Recommended").is_menu_item());
        assert!(!PopupMenuItem::separator().is_menu_item());
    }

    #[gpui::test]
    fn danger_items_use_theme_danger_color_only_when_actionable(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (danger, muted) = cx.update(|cx| (cx.theme().danger, cx.theme().muted_foreground));

        cx.update(|cx| {
            assert_eq!(danger_text_color(false, false, cx.theme()), None);
            assert_eq!(danger_text_color(true, false, cx.theme()), Some(danger));
            assert_eq!(danger_text_color(true, true, cx.theme()), Some(muted));
        });

        assert!(matches!(
            PopupMenuItem::new("Delete").danger(),
            PopupMenuItem::Item { danger: true, .. }
        ));
        assert!(matches!(
            PopupMenuItem::new("Open"),
            PopupMenuItem::Item { danger: false, .. }
        ));
        assert!(matches!(
            PopupMenuItem::link("Danger docs", "https://example.com").danger(),
            PopupMenuItem::Item {
                danger: true,
                is_link: true,
                ..
            }
        ));
        assert!(matches!(
            PopupMenuItem::separator().danger(),
            PopupMenuItem::Separator
        ));
    }

    #[gpui::test]
    fn scrollable_menu_that_fits_has_nothing_to_scroll(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (menu, cx) = cx.add_window_view(|_, cx| {
            PopupMenu::new(cx)
                .scrollable(true)
                .item(PopupMenuItem::new("One"))
                .item(PopupMenuItem::new("Two"))
                .item(PopupMenuItem::new("Three"))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        menu.read_with(cx, |menu, _| {
            assert_eq!(menu.scroll_handle.max_offset(), gpui::Point::default());
        });
    }

    #[gpui::test]
    fn long_menu_item_labels_stay_within_max_width(cx: &mut gpui::TestAppContext) {
        struct MenuHost {
            menu: Entity<PopupMenu>,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(self.menu.clone())
            }
        }

        cx.update(crate::init);
        let (host, cx) = cx.add_window_view(|_, cx| {
            let menu = cx.new(|cx| {
                PopupMenu::new(cx)
                    .max_w(px(160.))
                    .item(
                        PopupMenuItem::new(
                            "A very long menu item label that should truncate with an ellipsis",
                        )
                        .icon(IconName::Delete),
                    )
                    .item(PopupMenuItem::link(
                        "A very long external link label that should also truncate cleanly",
                        "https://example.com",
                    ))
                    .item(PopupMenuItem::element(|_, _| {
                        div()
                            .debug_selector(|| "long-element".into())
                            .min_w_0()
                            .truncate()
                            .child("A very long title drawn by an element that should truncate too")
                    }))
            });
            MenuHost { menu }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let element = cx.debug_bounds("long-element").unwrap();

        let menu = host.read_with(cx, |host, _| host.menu.clone());
        menu.read_with(cx, |menu, _| {
            assert!(
                menu.bounds.size.width > px(0.) && menu.bounds.size.width <= px(162.),
                "popup menu width {:?} must stay within max_w(160px) plus border",
                menu.bounds.size.width
            );
            assert!(
                element.right() < menu.bounds.right(),
                "an element row must end inside the menu: {element:?} in {:?}",
                menu.bounds
            );
            // Three single-line items (~26px each) plus padding/border stay compact without wrapping.
            assert!(
                menu.bounds.size.height < px(106.),
                "long labels should truncate to a single line instead of wrapping (height: {:?})",
                menu.bounds.size.height
            );
        });
    }

    /// A 230px wide menu at x 150 with "Settings" hovered, its submenu open,
    /// in a room that ends `room_right`: past the window with GPUI Fast, at
    /// the window's edge on the default backend. Only the frames the platform
    /// would deliver are drawn, no other input.
    fn open_submenu(
        cx: &mut gpui::TestAppContext,
        room_right: f32,
    ) -> (
        Entity<PopupMenu>,
        Entity<PopupMenu>,
        &mut gpui::VisualTestContext,
    ) {
        use gpui::{WindowBounds, WindowOptions, point, size};

        struct MenuHost {
            menu: Entity<PopupMenu>,
            shown: bool,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().when(self.shown, |this| {
                    this.child(
                        deferred(
                            anchored()
                                .position(point(px(150.), px(20.)))
                                .child(self.menu.clone()),
                        )
                        .extend_beyond_window(cx),
                    )
                })
            }
        }

        let window_width = if cfg!(feature = "gpui-fast") {
            400.
        } else {
            room_right
        };
        cx.update(crate::init);
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Point::default(),
                        size(px(window_width), px(300.)),
                    ))),
                    ..Default::default()
                },
                {
                    move |window, cx| {
                        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
                            menu.min_w(px(230.))
                                .item(PopupMenuItem::new("About"))
                                .submenu("Settings", window, cx, |menu, _, _| {
                                    menu.item(PopupMenuItem::new("Info"))
                                })
                        });
                        cx.new(|_| MenuHost { menu, shown: false })
                    }
                },
            )
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let menu = window.read_with(cx, |host, _| host.menu.clone()).unwrap();
        let cx = gpui::VisualTestContext::from_window(window.into(), cx).into_mut();
        #[cfg(feature = "gpui-fast")]
        cx.update(|window, _| {
            window.simulate_popup_room(Some(Bounds::from_corners(
                point(px(0.), px(-500.)),
                point(px(room_right), px(800.)),
            )))
        });
        window
            .update(cx, |host, _, cx| {
                host.shown = true;
                cx.notify();
            })
            .unwrap();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        menu.update(cx, |menu, cx| {
            menu.selected_index = Some(1);
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
        }
        let submenu = menu
            .read_with(cx, |menu, _| menu.active_submenu())
            .expect("the submenu is open");
        (menu, submenu, cx)
    }

    /// A menu shown beyond a 100px high window is as tall as its items where
    /// the screen has room for them, and scrolls where it has not.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn a_menu_beyond_the_window_is_limited_by_the_screen(cx: &mut gpui::TestAppContext) {
        use gpui::{point, size};

        struct MenuHost {
            menu: Entity<PopupMenu>,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    deferred(
                        Positioner::corner(Anchor::TopLeft, point(px(20.), px(20.)))
                            .margin(WINDOW_MARGIN)
                            .child(self.menu.clone()),
                    )
                    .extend_beyond_window(cx),
                )
            }
        }

        cx.update(crate::init);
        let mut open = |room: Option<Pixels>| {
            let (host, cx) = cx.add_window_view(|_, cx| MenuHost {
                menu: cx.new(|cx| {
                    (0..10).fold(PopupMenu::new(cx), |menu, ix| {
                        menu.menu_with_check(format!("Item {ix}"), ix == 9, Box::new(CheckItem))
                    })
                }),
            });
            cx.simulate_resize(size(px(400.), px(100.)));
            cx.update(|window, _| {
                window.simulate_popup_room(
                    room.map(|height| Bounds::new(Point::default(), size(px(800.), height))),
                )
            });
            // Measured on the first frame, limited and scrolled on the next.
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            for _ in 0..3 {
                cx.update(|window, cx| window.simulate_next_frame(cx));
            }
            host.read_with(cx, |host, cx| {
                let menu = host.menu.read(cx);
                (menu.bounds.size.height, menu.scroll_handle.max_offset().y)
            })
        };

        let (full, overflow) = open(Some(px(800.)));
        assert!(full > px(200.), "{full:?}");
        assert_eq!(overflow, px(0.));

        let (height, overflow) = open(Some(px(200.)));
        assert_eq!(height, px(200.) - WINDOW_MARGIN * 2.);
        assert_eq!(height + overflow, full);

        // The platform shows nothing beyond the window.
        let (height, overflow) = open(None);
        assert_eq!(height, px(100.) - WINDOW_MARGIN * 2.);
        assert_eq!(height + overflow, full);
    }

    /// A menu that was in the page between two popups takes the room of the
    /// second from its first frame, and keeps its highlighted item.
    ///
    /// The page needs another path for that. At the same path GPUI Fast cannot
    /// tell the move from drawing the menu again on its own, so the menu stays
    /// limited by the window.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn a_menu_back_from_the_page_takes_the_room_of_its_new_popup(cx: &mut gpui::TestAppContext) {
        use gpui::{point, size};

        struct MenuHost {
            menu: Entity<PopupMenu>,
            in_popup: bool,
            other_path: bool,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let menu = self.menu.clone();
                div().size_full().map(|this| {
                    if self.in_popup {
                        this.child(
                            deferred(
                                Positioner::corner(Anchor::TopLeft, point(px(20.), px(20.)))
                                    .margin(WINDOW_MARGIN)
                                    .child(menu),
                            )
                            .extend_beyond_window(cx),
                        )
                    } else if self.other_path {
                        this.child(div().id("page").child(menu))
                    } else {
                        this.child(menu)
                    }
                })
            }
        }

        cx.update(crate::init);
        for other_path in [true, false] {
            let (host, cx) = cx.add_window_view(|_, cx| MenuHost {
                menu: cx.new(|cx| {
                    (0..10).fold(PopupMenu::new(cx), |menu, ix| {
                        menu.menu(format!("Item {ix}"), Box::new(CheckItem))
                    })
                }),
                in_popup: true,
                other_path,
            });
            cx.simulate_resize(size(px(400.), px(100.)));
            let menu = host.read_with(cx, |host, _| host.menu.clone());
            menu.update(cx, |menu, _| menu.selected_index = Some(3));

            // The height on each of three frames after the move.
            let mut show = |in_popup: bool, room: Pixels| {
                cx.update(|window, cx| {
                    let room = Bounds::new(Point::default(), size(px(800.), room));
                    window.simulate_popup_room(Some(room));
                    host.update(cx, |host, cx| {
                        host.in_popup = in_popup;
                        cx.notify();
                    });
                    window.refresh();
                });
                [(); 3].map(|_| {
                    cx.update(|window, cx| {
                        window.draw(cx).clear(cx);
                        let height = menu.read(cx).bounds.size.height;
                        window.simulate_next_frame(cx);
                        height
                    })
                })
            };

            let limited = px(200.) - WINDOW_MARGIN * 2.;
            assert_eq!(show(true, px(200.))[1..], [limited; 2]);
            let in_page = show(false, px(200.))[2];
            let in_roomy_popup = show(true, px(800.));
            let full = in_roomy_popup[2];
            assert!(full > limited, "{full:?}");
            if other_path {
                assert_eq!(in_page, full);
                assert_eq!(in_roomy_popup, [full; 3]);
            } else {
                assert_eq!(in_page, px(100.) - WINDOW_MARGIN * 2.);
            }
            assert_eq!(menu.read_with(cx, |menu, _| menu.selected_index), Some(3));
        }
    }

    /// With room for the submenu but not for its parent's width on the
    /// right, it opens on the right from its first frame, 4px from the parent.
    #[gpui::test]
    fn a_submenu_opens_on_the_side_with_room_for_it(cx: &mut gpui::TestAppContext) {
        let (menu, submenu, cx) = open_submenu(cx, 540.);
        let parent = menu.read_with(cx, |menu, _| menu.bounds);
        let (bounds, side) = submenu.read_with(cx, |menu, _| (menu.bounds, menu.side));

        assert_eq!(parent.right(), px(380.));
        assert!(bounds.size.width < px(160.), "{bounds:?}");
        assert_eq!(
            bounds.left(),
            parent.right() + px(4.),
            "{parent:?} {bounds:?}"
        );
        assert_eq!(side, Side::Right);
    }

    /// Without room on the right, the submenu opens on the left, 4px from the
    /// parent, and the arrow keys follow it: Left enters it, Right leaves it.
    #[gpui::test]
    fn a_submenu_without_room_on_the_right_opens_on_the_left(cx: &mut gpui::TestAppContext) {
        let (menu, submenu, cx) = open_submenu(cx, 430.);
        let parent = menu.read_with(cx, |menu, _| menu.bounds);
        let (bounds, side) = submenu.read_with(cx, |menu, _| (menu.bounds, menu.side));

        assert_eq!(
            bounds.right(),
            parent.left() - px(4.),
            "{parent:?} {bounds:?}"
        );
        assert_eq!(side, Side::Left);

        let focused = |menu: &Entity<PopupMenu>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| menu.read(cx).focus_handle.is_focused(window))
        };
        cx.update(|window, cx| {
            let handle = menu.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        });
        cx.dispatch_action(SelectLeft);
        assert!(focused(&submenu, cx), "Left enters the submenu");
        cx.dispatch_action(SelectRight);
        assert!(focused(&menu, cx), "Right goes back to its parent");
    }

    #[test]
    fn test_submenu_placement() {
        use gpui::{point, size};

        assert_eq!(
            submenu_attachment(false),
            (Anchor::TopRight, Anchor::TopLeft)
        );
        assert_eq!(
            submenu_attachment(true),
            (Anchor::TopLeft, Anchor::TopRight)
        );

        let item = Bounds::new(point(px(104.), px(50.)), size(px(182.), px(26.)));
        assert_eq!(
            submenu_target(item, px(16.)),
            Bounds::from_corners(point(px(96.), px(46.)), point(px(294.), px(80.)))
        );

        let parent = Bounds::new(point(px(100.), px(20.)), size(px(190.), px(260.)));
        let right = Bounds::new(point(px(294.), px(46.)), size(px(128.), px(134.)));
        let left = Bounds::new(point(px(-32.), px(46.)), size(px(128.), px(134.)));
        assert_eq!(side_of(right, parent), Side::Right);
        assert_eq!(side_of(left, parent), Side::Left);
    }

    #[gpui::test]
    fn long_submenu_labels_stay_within_max_width(cx: &mut gpui::TestAppContext) {
        struct MenuHost {
            menu: Entity<PopupMenu>,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(self.menu.clone())
            }
        }

        cx.update(crate::init);
        let (host, cx) = cx.add_window_view(|window, cx| {
            let menu = PopupMenu::build(window, cx, |menu, window, cx| {
                menu.max_w(px(160.)).submenu(
                    "Left: a-repository-name@e6b8a2bdbded8e6fe9b76f8273dd77d278c679df",
                    window,
                    cx,
                    |menu, _, _| menu.item(PopupMenuItem::new("Copy Path")),
                )
            });
            MenuHost { menu }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let menu = host.read_with(cx, |host, _| host.menu.clone());
        let menu_bounds = menu.read_with(cx, |menu, _| menu.bounds);
        let label = cx.debug_bounds("submenu-label").unwrap();
        assert!(
            label.right() <= menu_bounds.right(),
            "submenu label {:?} must end inside the menu {:?}, leaving room for the arrow",
            label,
            menu_bounds
        );
        // One single-line item (~26px) plus padding/border.
        assert!(
            menu_bounds.size.height < px(48.),
            "a long submenu label should truncate to a single line instead of wrapping (height: {:?})",
            menu_bounds.size.height
        );
    }

    /// Hovering a disabled submenu row must not select it: a selected row
    /// draws its submenu and lets the arrow keys enter it, so a disabled one
    /// would open and take focus like an enabled one.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_disabled_submenu_does_not_open_on_hover(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, ElementId, Render};
        use gpui_base::test_support::find;

        struct MenuHost {
            menu: Entity<PopupMenu>,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(self.menu.clone())
            }
        }

        cx.update(crate::init);
        let (host, cx) = cx.add_window_view(|window, cx| {
            let menu = PopupMenu::build(window, cx, |menu, window, cx| {
                let submenu = PopupMenu::build(window, cx, |menu, _, _| {
                    menu.item(PopupMenuItem::new("Child"))
                });
                menu.item(PopupMenuItem::new("One"))
                    .item(PopupMenuItem::submenu("Disabled", submenu).disabled(true))
                    .item(PopupMenuItem::new("Two"))
            });
            MenuHost { menu }
        });
        let menu = host.read_with(cx, |host, _| host.menu.clone());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let (disabled_row, enabled_row) = cx.update(|window, _| {
            let bounds = |ix: usize| {
                find(window, &[], &ElementId::from(ix))
                    .unwrap_or_else(|| panic!("missing menu row {ix}"))
                    .bounds()
            };
            (bounds(1), bounds(0))
        });

        cx.simulate_mouse_move(disabled_row.center(), None, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        menu.read_with(cx, |menu, _| {
            assert_eq!(
                menu.selected_index, None,
                "hover must not select a disabled row"
            );
            assert!(menu.active_submenu().is_none());
        });
        cx.update(|window, _| {
            assert!(
                find(window, &[], &"submenu".into()).is_none(),
                "a disabled submenu row must not open its submenu"
            );
        });

        // The same hover on an enabled row selects it, so the check above is
        // not passing because hover never reached the menu at all.
        cx.simulate_mouse_move(enabled_row.center(), None, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        menu.read_with(cx, |menu, _| {
            assert_eq!(menu.selected_index, Some(0), "hover selects an enabled row");
        });
    }

    /// An application menu keeps a submenu disabled, as it does an action.
    #[gpui::test]
    fn an_application_submenu_keeps_its_disabled_state(cx: &mut gpui::TestAppContext) {
        use gpui::{Menu, MenuItem};

        cx.update(crate::init);
        let cx = cx.add_empty_window();
        let menu = cx.update(|window, cx| {
            PopupMenu::build(window, cx, |menu, window, cx| {
                let items = [true, false].map(|disabled| {
                    MenuItem::submenu(Menu::new("Recent").disabled(disabled)).owned()
                });
                menu.with_menu_items(items, None, window, cx)
            })
        });
        let disabled = menu.read_with(cx, |menu, _| {
            menu.menu_items
                .iter()
                .map(|item| matches!(item, PopupMenuItem::Submenu { disabled: true, .. }))
                .collect::<Vec<_>>()
        });
        assert_eq!(disabled, [true, false]);
    }

    /// `rebuild` replaces the menu's items in place. `checkable` holds the
    /// indexes of the items added as options, so it has to go with them:
    /// kept, an index that was an option in the old menu marked whatever new
    /// item took that place as one, and assistive technology announced a
    /// plain command as "not checked" instead of not a toggle.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn rebuilding_a_menu_forgets_which_items_were_options(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, ElementId, Render};
        use gpui_base::test_support::find;

        struct MenuHost {
            menu: Entity<PopupMenu>,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(self.menu.clone())
            }
        }

        cx.update(crate::init);
        let (host, cx) = cx.add_window_view(|_, cx| {
            let menu = cx
                .new(|cx| PopupMenu::new(cx).menu_with_check("Option", true, Box::new(CheckItem)));
            MenuHost { menu }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let menu = host.read_with(cx, |host, _| host.menu.clone());
        let checked = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _| {
                find(window, &[], &ElementId::from(0usize))
                    .expect("the first item is drawn")
                    .checked()
            })
        };
        assert_eq!(
            checked(cx),
            Some(true),
            "a checked option reports its check"
        );

        menu.update_in(cx, |menu, window, cx| {
            menu.rebuild(window, cx, |menu, _, _| {
                menu.menu("Plain", Box::new(CheckItem))
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert_eq!(
            checked(cx),
            None,
            "an item that took an option's place is not an option"
        );
    }

    /// An element item carries an action like any other row, so it shows the
    /// action shortcut too: the custom element is its content, not a
    /// replacement for the menu item around it.
    #[gpui::test]
    fn an_element_item_shows_its_action_shortcut(cx: &mut gpui::TestAppContext) {
        use gpui::KeyBinding;

        struct MenuHost {
            menu: Entity<PopupMenu>,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .key_context(ELEMENT_SHORTCUT_CONTEXT)
                    .child(self.menu.clone())
            }
        }

        cx.update(|cx| {
            crate::init(cx);
            cx.bind_keys([
                KeyBinding::new("ctrl-a", PlainAction, Some(ELEMENT_SHORTCUT_CONTEXT)),
                KeyBinding::new("ctrl-b", ElementAction, Some(ELEMENT_SHORTCUT_CONTEXT)),
            ]);
        });
        let (host, cx) = cx.add_window_view(|_, cx| {
            let menu = cx.new(|cx| {
                PopupMenu::new(cx)
                    .item(PopupMenuItem::new("Plain").action(Box::new(PlainAction)))
                    .item(
                        PopupMenuItem::element(|_, _| div().child("Custom"))
                            .action(Box::new(ElementAction)),
                    )
            });
            MenuHost { menu }
        });
        let focus = host.read_with(cx, |host, cx| host.menu.read(cx).focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            cx.debug_bounds("kbd:ctrl-a").is_some(),
            "a plain item shows its action shortcut"
        );
        assert!(
            cx.debug_bounds("kbd:ctrl-b").is_some(),
            "an element item shows its action shortcut"
        );
    }

    /// A menu that opens with a placeholder and is rebuilt with its content
    /// keeps the frame budget it had when it opened. `scroll_to_checked_item`
    /// gives up while there is nothing checked to scroll to, so a rebuild has
    /// to give it a fresh budget, or the menu never scrolls to the checked
    /// item of the content that replaced the placeholder.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn rebuilding_a_menu_scrolls_to_its_checked_item(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render};

        struct MenuHost {
            menu: Entity<PopupMenu>,
        }

        impl Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(self.menu.clone())
            }
        }

        cx.update(crate::init);
        let (host, cx) = cx.add_window_view(|_, cx| {
            let menu = cx.new(|cx| {
                PopupMenu::new(cx)
                    .scrollable(true)
                    .max_h(px(80.))
                    .menu("Loading...", Box::new(CheckItem))
            });
            MenuHost { menu }
        });
        // The placeholder has nothing checked, so the menu spends its frames.
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let menu = host.read_with(cx, |host, _| host.menu.clone());
        menu.update_in(cx, |menu, window, cx| {
            menu.rebuild(window, cx, |menu, _, _| {
                (0..10).fold(menu, |menu, ix| {
                    menu.menu_with_check(format!("Option {ix}"), ix == 9, Box::new(CheckItem))
                })
            });
        });
        // The new items are measured on the first frame and scrolled on the
        // next one.
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });

        menu.read_with(cx, |menu, _| {
            assert!(
                menu.scroll_handle.offset().y < px(0.),
                "the rebuilt menu scrolled to its checked item, offset {:?}",
                menu.scroll_handle.offset()
            );
        });
    }

    fn fruit_menu(cx: &mut Context<PopupMenu>) -> PopupMenu {
        PopupMenu::new(cx)
            .menu_with_check("Apple", false, Box::new(CheckItem))
            .menu_with_check("Banana", false, Box::new(CheckItem))
            .menu_with_check_and_disabled("Blackberry", false, Box::new(CheckItem), true)
            .menu_with_check("Cherry", true, Box::new(CheckItem))
            .menu_with_check("Blueberry", false, Box::new(CheckItem))
    }

    fn selected_label(
        menu: &Entity<PopupMenu>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<String> {
        menu.read_with(cx, |menu, _| {
            let ix = menu.selected_index?;
            match &menu.menu_items[ix] {
                PopupMenuItem::Item { label, .. } => Some(label.to_string()),
                _ => None,
            }
        })
    }

    #[gpui::test]
    fn a_picker_that_opens_on_its_checked_item_highlights_it(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (menu, cx) = cx.add_window_view(|_, cx| {
            let mut menu = fruit_menu(cx);
            menu.set_picker();
            menu
        });
        let focus = menu.read_with(cx, |menu, _| menu.focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Cherry"));

        cx.simulate_keystrokes("down");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Blueberry"));
    }

    #[gpui::test]
    fn a_menu_of_commands_opens_with_nothing_highlighted(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (menu, cx) = cx.add_window_view(|_, cx| {
            let mut menu = fruit_menu(cx);
            menu.set_picker();
            menu.set_opens_on_checked_item(false);
            menu
        });

        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(selected_label(&menu, cx), None);
    }

    /// An application's own menu may hold toggles, and it may open again after
    /// each choice: Enter must not clear one the user did not move to.
    #[gpui::test]
    fn a_menu_the_application_shows_opens_with_nothing_highlighted(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (menu, cx) = cx.add_window_view(|_, cx| fruit_menu(cx));
        let focus = menu.read_with(cx, |menu, _| menu.focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(selected_label(&menu, cx), None);

        cx.simulate_keystrokes("down");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Apple"));
    }

    #[gpui::test]
    fn typing_highlights_the_item_that_starts_with_the_letters(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (menu, cx) = cx.add_window_view(|_, cx| fruit_menu(cx));
        let focus = menu.read_with(cx, |menu, _| menu.focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // The menu skips the disabled Blackberry.
        // The same letter again moves to the next item that starts with it.
        // After the last item, the search continues from the first item.
        cx.simulate_keystrokes("b");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Banana"));
        cx.simulate_keystrokes("b");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Blueberry"));
        cx.simulate_keystrokes("b");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Banana"));

        // After a pause, the letters start a new prefix.
        cx.executor().advance_clock(TYPE_SELECT_TIMEOUT);
        cx.simulate_keystrokes("b l");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Blueberry"));
        cx.executor().advance_clock(TYPE_SELECT_TIMEOUT);
        cx.simulate_keystrokes("a");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Apple"));

        // A key pressed with a modifier is a shortcut,
        // even when it types a letter, as Option does on macOS.
        cx.executor().advance_clock(TYPE_SELECT_TIMEOUT);
        cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::alt(),
                key: "b".into(),
                key_char: Some("b".into()),
            },
            is_held: false,
            prefer_character_input: false,
        });
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("Apple"));
    }

    #[gpui::test]
    fn typing_highlights_a_custom_item_by_its_accessibility_label(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (menu, cx) = cx.add_window_view(|_, cx| {
            let custom = || PopupMenuItem::element(|_, _| div().child("Banana"));
            PopupMenu::new(cx)
                .label("Berries")
                .item(custom())
                .item(custom().accessibility_label("Banana").disabled(true))
                .item(custom().accessibility_label("Banana"))
        });
        let focus = menu.read_with(cx, |menu, _| menu.focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Only the last item is both enabled and named.
        cx.simulate_keystrokes("b");
        assert_eq!(menu.read_with(cx, |menu, _| menu.selected_index), Some(3));
    }

    #[gpui::test]
    fn space_activates_the_highlighted_item_unless_letters_come_before_it(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;

        cx.update(crate::init);
        let activated = Rc::new(RefCell::new(Vec::new()));
        let (menu, cx) = cx.add_window_view({
            let activated = activated.clone();
            move |_, cx| {
                let item = |label: &'static str| {
                    let activated = activated.clone();
                    PopupMenuItem::new(label)
                        .on_click(move |_, _, _| activated.borrow_mut().push(label))
                };
                PopupMenu::new(cx)
                    .item(item("Newark"))
                    .item(item("New York"))
            }
        });
        let focus = menu.read_with(cx, |menu, _| menu.focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // With nothing highlighted a space does nothing.
        cx.simulate_keystrokes("space");
        assert!(activated.borrow().is_empty());

        cx.simulate_keystrokes("n e w space y");
        assert_eq!(selected_label(&menu, cx).as_deref(), Some("New York"));
        assert!(activated.borrow().is_empty());

        cx.executor().advance_clock(TYPE_SELECT_TIMEOUT);
        cx.simulate_keystrokes("space");
        assert_eq!(*activated.borrow(), ["New York"]);
    }
}
