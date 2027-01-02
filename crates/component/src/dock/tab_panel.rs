//! The gpui-component appearance for a tab group.
//!
//! `gpui_base::dock::TabGroup` owns the behavior — membership, the displayed
//! tab, drag hit-testing, the zoom flag — and draws none of it. Everything
//! visible is here: the tab bar, the toolbar, the ellipsis menu, the dock
//! collapse affordances, the drop placeholder, and the styled drag preview.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    Anchor, AnyElement, AnyView, App, AppContext as _, ClickEvent, Context, Div, Empty,
    FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement as _, StyleRefinement, Styled as _, Window,
    div, prelude::FluentBuilder as _, px, rems,
};
use gpui_base::{
    LogicalStyledExt as _, cached_unless_a11y,
    dock::{
        AnyDrag, DockPlacement, DragPanel, DropIndicator, NodeId, PaneNode, PaneRef, PanelId,
        TabGroupContext, TabGroupRenderer,
    },
    spring,
};
use rust_i18n::t;

use crate::{
    ActiveTheme as _, ElementExt as _, IconName, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    dock::{
        ClosePanel, PanelControl, PanelHandle, PanelStyle, PanelView, SkinShared, ToggleZoom,
        toggle_dock_by_user,
    },
    h_flex,
    menu::{DropdownMenu as _, PopupMenu},
    tab::{DRAG_PREVIEW_MAX_WIDTH, Tab, TabBar, TabVariant},
};

/// Names the tab bar's zoom button in the debug-bounds map, so a test can ask
/// a really-drawn frame whether the control was offered.
const ZOOM_CONTROL_SELECTOR: &str = "dock-tab-bar-zoom-control";

/// Debug-bounds selector for the toolbar's ellipsis menu button, for tests.
const MENU_BUTTON_SELECTOR: &str = "dock-tab-bar-menu-button";

/// Debug-bounds selector for the tab bar's trailing controls, for tests.
const TAB_BAR_SUFFIX_SELECTOR: &str = "dock-tab-bar-suffix";

/// Debug-bounds selector for a tab's close (X) button, for tests.
const CLOSE_BUTTON_SELECTOR: &str = "dock-tab-close-button";

/// Debug-bounds selector prefix for a tab, suffixed with its panel index.
const TAB_SELECTOR: &str = "dock-tab";

/// Debug-bounds selector for the one-panel title row, for tests.
const TITLE_SELECTOR: &str = "dock-tab-title";

/// Debug-bounds selector prefix for a dock's collapse button, suffixed with
/// its placement.
const DOCK_TOGGLE_SELECTOR: &str = "dock-toggle";

/// Debug-bounds selector for the drag preview, for tests.
const DRAG_PREVIEW_SELECTOR: &str = "dock-drag-preview";

/// The preview that follows the cursor while a panel is dragged.
///
/// `gpui_base::dock::DragPanel` is the payload and draws nothing; this is the
/// appearance half, reintroduced here.
pub struct DragPanelPreview {
    panel: Arc<dyn gpui_base::dock::PanelView>,
    drag: DragPanel,
}

impl Render for DragPanelPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drag = self.drag.clone();

        // Measured around the preview, as its own children are laid out inside
        // its border.
        div()
            .on_prepaint(move |bounds, _, _| drag.set_preview_size(bounds.size))
            .child(
                div()
                    .id("drag-panel")
                    .debug_selector(|| DRAG_PREVIEW_SELECTOR.into())
                    .cursor_grab()
                    .py_1()
                    .px_3()
                    .max_w(DRAG_PREVIEW_MAX_WIDTH)
                    .truncate()
                    // GPUI draws the preview outside `Root`, which sets the
                    // font of everything else in the window.
                    .font_family(cx.theme().font_family.clone())
                    .text_sm()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .text_color(cx.theme().tab_foreground)
                    .bg(cx.theme().tokens.tab_active)
                    .opacity(0.75)
                    .child(panel_title(&self.panel, window, cx)),
            )
    }
}

/// A panel's title, or its registered name when it reached base without this
/// crate's handle and so carries no presentation. See [`PanelHandle::of`].
pub(crate) fn panel_title(
    panel: &Arc<dyn gpui_base::dock::PanelView>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(handle) = PanelHandle::of(panel) else {
        let name = panel.panel_name(cx);
        warn_unwrapped_once(panel.panel_id(cx), name);
        return SharedString::from(name).into_any_element();
    };
    handle.title(window, cx)
}

thread_local! {
    /// Panels already warned about. `panel_title` sits on the render path, so
    /// an unguarded warning would repeat at frame rate and bury the very
    /// signal it exists to give.
    ///
    /// Keyed by panel rather than a bare `Once` so a second wrongly installed
    /// panel is still named, and a runtime set rather than a `debug_assert!`
    /// so a release build says it too — the consequence is a shipped app whose
    /// tabs are titleless, which is exactly when someone needs to be told.
    /// Thread-local because rendering happens on one thread, so no lock is
    /// needed.
    static WARNED_UNWRAPPED: RefCell<HashSet<PanelId>> = RefCell::new(HashSet::new());
}

/// Say once, per panel, that a panel reached the skin without its
/// presentation handle. Silent otherwise, and visual-only: the panel docks,
/// drags and persists, it just has no title. The shorter method is the wrong
/// one — `DockLayout::panel` and `DockArea::add_panel` accept a
/// `gpui_component::dock::Panel` and store the bare entity — so this says
/// which panel and what to call instead.
fn warn_unwrapped_once(panel: PanelId, name: &'static str) {
    if !WARNED_UNWRAPPED.with(|warned| warned.borrow_mut().insert(panel)) {
        return;
    }
    tracing::warn!(
        panel = name,
        "dock panel reached the skin without its presentation handle, so it \
         draws its panel name instead of its title; install it with \
         `gpui_component::dock::panel_handle(..)` and `DockLayout::panel_view` \
         / `DockArea::add_panel_view` rather than `DockLayout::panel` / \
         `DockArea::add_panel`"
    );
}

/// Where the zoom affordance goes for the group's displayed panel, or `None`
/// when there is none to offer.
///
/// Two questions, and both have to be asked. [`Panel::zoom_control`] says
/// *where* the control appears; [`gpui_base::dock::Panel::zoomable`] says
/// whether zooming happens at all, and base refuses a zoom that fails it. The
/// old dock had a single `zoomable() -> Option<PanelControl>` that could not
/// disagree with itself; split across the seam it can, and a panel answering
/// `zoomable() == false` with `zoom_control() == Some(Toolbar)` would
/// otherwise draw a button that does nothing.
fn zoom_control(group: &TabGroupContext, cx: &App) -> Option<PanelControl> {
    let panel = group.active_panel()?;
    panel
        .zoomable(cx)
        .then(|| PanelHandle::of(panel).and_then(|handle| handle.zoom_control(cx)))
        .flatten()
}

/// The toolbar's ellipsis menu: the panel's own entries, then Zoom when the
/// panel puts it in the menu, then Close when the group may close the panel.
fn panel_menu(
    menu: PopupMenu,
    panel: Option<&Arc<dyn PanelView>>,
    zoomed: bool,
    menu_zoom: bool,
    closable: bool,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    menu.when_some(panel, |menu, panel| panel.dropdown_menu(menu, window, cx))
        .separator()
        .when(menu_zoom, |menu| {
            menu.menu(
                match zoomed {
                    true => t!("Dock.Zoom Out"),
                    false => t!("Dock.Zoom In"),
                },
                Box::new(ToggleZoom),
            )
        })
        .when(closable, |menu| {
            menu.separator()
                .menu(t!("Dock.Close"), Box::new(ClosePanel))
        })
}

/// The payload for dragging the tab at `ix` out of its group, or `None` when
/// this group must not be rearranged.
///
/// The guard is the skin's. [`TabGroupContext::drag_panel`] answers for any
/// tab in range whether or not the group may be rearranged, so a tab bar that
/// forgets to ask [`TabGroupContext::is_draggable`] makes a group that has
/// nowhere to go — a dock's last group, a locked dock — draggable anyway. The
/// old dock asked the same question, spelled `state.draggable`.
fn tab_drag(group: &TabGroupContext, ix: usize, cx: &App) -> Option<DragPanel> {
    group
        .is_draggable()
        .then(|| group.drag_panel(ix, cx))
        .flatten()
}

/// The left-most, top-most tab group in a container that `is_shown` accepts —
/// where a left dock's collapse affordance goes. Mirrors the old
/// `StackPanel::left_top_tab_panel`.
fn left_top_group(node: &PaneNode, is_shown: &dyn Fn(&[PanelId]) -> bool) -> Option<NodeId> {
    match node.kind() {
        PaneRef::Tabs { panels, .. } => is_shown(panels).then(|| node.id()),
        PaneRef::Split { children, .. } => children
            .iter()
            .find_map(|child| left_top_group(child, is_shown)),
    }
}

/// The right-most, top-most tab group that `is_shown` accepts. A vertical
/// split stacks its children, so its *first* child is the top one; a
/// horizontal split's last child is the right-most. Mirrors the old
/// `StackPanel::right_top_tab_panel`.
fn right_top_group(node: &PaneNode, is_shown: &dyn Fn(&[PanelId]) -> bool) -> Option<NodeId> {
    let find = |child| right_top_group(child, is_shown);
    match node.kind() {
        PaneRef::Tabs { panels, .. } => is_shown(panels).then(|| node.id()),
        PaneRef::Split { axis, children, .. } => match axis {
            gpui::Axis::Vertical => children.iter().find_map(find),
            gpui::Axis::Horizontal => children.iter().rev().find_map(find),
        },
    }
}

/// One tab group's appearance.
///
/// Built per group — `DockAreaRenderer::tab_group_renderer` is called once per
/// container — so the tab bar's scroll position belongs to the group whose
/// tabs it scrolls.
pub(crate) struct TabGroupSkin {
    shared: Rc<SkinShared>,
    scroll_handle: ScrollHandle,
    /// The displayed tab the last frame drew, so a change scrolls the new tab
    /// into view. The old dock recorded this at the moment of selection; the
    /// group now owns selection, so the skin notices instead of being told.
    last_active_ix: Rc<Cell<Option<usize>>>,
    /// A reveal asked for but not placed yet, as the panel's index in the
    /// group. It is mapped to a visible position on every frame it is
    /// pending, since the visible tabs can change before it is placed.
    ///
    /// `ScrollHandle::scroll_to_item` aligns a tab wider than the strip at its
    /// left edge, which is the tab's end in a right-to-left strip. Correcting
    /// that needs the strip's bounds, which only exist once it has been laid
    /// out, so the request waits a frame rather than guessing.
    pending_reveal: Cell<Option<usize>>,
    /// Whether the frame that would place `pending_reveal` was asked for.
    reveal_frame_asked: Cell<bool>,
    /// Lent to the menu built only to ask whether it has entries. That menu is
    /// never shown, so it needs no focus handle of its own each frame.
    menu_probe_focus: OnceCell<FocusHandle>,
}

impl TabGroupSkin {
    pub(crate) fn new(shared: Rc<SkinShared>) -> Self {
        Self {
            shared,
            scroll_handle: ScrollHandle::default(),
            last_active_ix: Rc::new(Cell::new(None)),
            pending_reveal: Cell::new(None),
            reveal_frame_asked: Cell::new(false),
            menu_probe_focus: OnceCell::new(),
        }
    }

    /// Whether the header is a tab strip, rather than a title row or nothing,
    /// for this many visible panels. Counting past two changes nothing.
    fn draws_tab_strip(&self, visible: usize) -> bool {
        match visible {
            0 => false,
            1 => self.shared.panel_style() == PanelStyle::TabBar,
            _ => true,
        }
    }

    /// Whether this group is part of the closed bottom dock, whose strip opens
    /// the dock again when clicked.
    fn in_closed_bottom_dock(&self, group: &TabGroupContext, cx: &App) -> bool {
        self.shared.area().upgrade().is_some_and(|area| {
            let area = area.read(cx);
            !area.is_dock_open(DockPlacement::Bottom)
                && area
                    .layout(DockPlacement::Bottom)
                    .is_some_and(|tree| tree.find_node(group.node()).is_some())
        })
    }

    /// Whether a dock's collapse affordance belongs in *this* group's tab bar,
    /// and which way it points. `None` means this group draws none.
    fn dock_toggle_button(
        &self,
        placement: DockPlacement,
        group: &TabGroupContext,
        cx: &mut App,
    ) -> Option<Button> {
        if group.is_zoomed() || !self.shared.is_toggle_button_visible() {
            return None;
        }

        let area = self.shared.area().upgrade()?;
        let area = area.read(cx);
        // A dock that does not exist is not collapsible, so this covers the
        // old `left_dock.is_some()` test too.
        if !area.is_dock_collapsible(placement) {
            return None;
        }

        // A group whose panels are all hidden is not drawn, so it cannot carry
        // the button. With nothing shown at all the first group still does.
        let is_shown = |panels: &[PanelId]| {
            panels
                .iter()
                .any(|id| area.panel(*id).is_some_and(|panel| panel.visible(cx)))
        };
        let left_top = |container| {
            let root = area.layout(container)?.root();
            left_top_group(root, &is_shown).or_else(|| left_top_group(root, &|_| true))
        };
        let right_top = |container| {
            let root = area.layout(container)?.root();
            right_top_group(root, &is_shown).or_else(|| right_top_group(root, &|_| true))
        };
        let designated = match placement {
            DockPlacement::Left => left_top(DockPlacement::Center),
            DockPlacement::Right => right_top(DockPlacement::Center),
            DockPlacement::Bottom => left_top(DockPlacement::Bottom),
            DockPlacement::Center => None,
        };
        if designated != Some(group.node()) {
            return None;
        }

        let is_open = area.is_dock_open(placement);
        // The icon shows the physical side the dock sits on.
        let icon = match (
            placement.physical(gpui_base::LayoutDirection::global(cx)),
            is_open,
        ) {
            (DockPlacement::Left, true) => IconName::PanelLeft,
            (DockPlacement::Left, false) => IconName::PanelLeftOpen,
            (DockPlacement::Right, true) => IconName::PanelRight,
            (DockPlacement::Right, false) => IconName::PanelRightOpen,
            (DockPlacement::Bottom, true) => IconName::PanelBottom,
            (DockPlacement::Bottom, false) => IconName::PanelBottomOpen,
            (DockPlacement::Center, _) => return None,
        };

        let area = self.shared.area().clone();
        Some(
            Button::new(("toggle-dock", placement as usize))
                .icon(icon)
                .xsmall()
                .ghost()
                .tab_stop(false)
                .tooltip(match is_open {
                    true => t!("Dock.Collapse"),
                    false => t!("Dock.Expand"),
                })
                .debug_selector(move || format!("{DOCK_TOGGLE_SELECTOR}-{placement:?}"))
                .on_click(move |_, window, cx| {
                    // The collapsed title row around it opens the dock too.
                    cx.stop_propagation();
                    _ = area.update(cx, |area, cx| {
                        toggle_dock_by_user(area, placement, window, cx)
                    });
                }),
        )
    }

    /// The trailing controls: the panel's own buttons, the zoom affordance,
    /// and the ellipsis menu.
    fn render_toolbar(
        &self,
        group: &Rc<TabGroupContext>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Div> {
        if group.is_collapsed() {
            return None;
        }

        let zoomed = group.is_zoomed();
        let handle = group.active_panel().and_then(PanelHandle::of);
        let control = zoom_control(group, cx);
        let toolbar_zoom = control.is_some_and(|control| control.toolbar_visible());
        let menu_zoom = control.is_some_and(|control| control.menu_visible());
        let closable = group.is_closable();
        let buttons = handle
            .and_then(|handle| handle.toolbar_buttons(window, cx))
            .filter(|buttons| !buttons.is_empty());
        let panel = handle.map(|handle| handle.panel());
        // Only a panel's own entries can still fill the menu, and only asking
        // the panel tells; the common configurations never reach the probe.
        let has_menu = closable
            || menu_zoom
            || panel.as_ref().is_some_and(|panel| {
                let focus_handle = self.menu_probe_focus.get_or_init(|| cx.focus_handle());
                let probe = PopupMenu::with_focus_handle(focus_handle.clone());
                panel.dropdown_menu(probe, window, cx).has_enabled_items()
            });
        let zoom = match (zoomed, toolbar_zoom) {
            (true, _) => Some(("zoom-out", IconName::Minimize, t!("Dock.Zoom Out"))),
            (false, true) => Some(("zoom-in", IconName::Maximize, t!("Dock.Zoom In"))),
            (false, false) => None,
        };
        if buttons.is_none() && zoom.is_none() && !has_menu {
            return None;
        }

        Some(
            h_flex()
                .gap_1()
                .occlude()
                .when_some(buttons, |this, buttons| {
                    this.children(
                        buttons
                            .into_iter()
                            .map(|button| button.xsmall().ghost().tab_stop(false)),
                    )
                })
                .when_some(zoom, |this, (id, icon, tooltip)| {
                    this.child(
                        Button::new(id)
                            .icon(icon)
                            .xsmall()
                            .ghost()
                            .tab_stop(false)
                            .tooltip_with_action(tooltip, &ToggleZoom, None)
                            .selected(zoomed)
                            // Whether this button was drawn is the whole of
                            // the `zoom_control` decision, and there is no
                            // other way to ask a drawn tree about it. A no-op
                            // outside test builds; see `debug_selector`.
                            .debug_selector(|| ZOOM_CONTROL_SELECTOR.to_string())
                            .on_click({
                                let group = group.clone();
                                move |_, window, cx| group.toggle_zoom(window, cx)
                            }),
                    )
                })
                .when(has_menu, |this| {
                    this.child(
                        Button::new("menu")
                            .icon(IconName::Ellipsis)
                            // Looked up only when it is read: the bar draws every frame.
                            .when(
                                window.is_a11y_active() || cfg!(feature = "test-support"),
                                |this| this.accessibility_label(t!("Dock.Panel Menu")),
                            )
                            .xsmall()
                            .ghost()
                            .tab_stop(false)
                            .debug_selector(|| MENU_BUTTON_SELECTOR.to_string())
                            .dropdown_menu(move |menu, window, cx| {
                                panel_menu(
                                    menu,
                                    panel.as_ref(),
                                    zoomed,
                                    menu_zoom,
                                    closable,
                                    window,
                                    cx,
                                )
                            })
                            .anchor(Anchor::TopRight),
                    )
                }),
        )
    }

    /// The one-panel title bar: no tabs, just the title and the controls.
    fn render_title(
        &self,
        group: &Rc<TabGroupContext>,
        ix: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let panel = &group.panels()[ix];
        let left_button = self.dock_toggle_button(DockPlacement::Left, group, cx);
        let bottom_button = self.dock_toggle_button(DockPlacement::Bottom, group, cx);
        let right_button = self.dock_toggle_button(DockPlacement::Right, group, cx);
        let has_leading = left_button.is_some() || bottom_button.is_some();
        let handle = PanelHandle::of(panel);
        let title_style = handle.and_then(|handle| handle.title_style(cx));
        // A collapsed strip has no content, so nothing is rearranged in it.
        let collapsed = group.is_collapsed();
        let drag = (!collapsed).then(|| tab_drag(group, ix, cx)).flatten();
        let opens_dock = collapsed && self.in_closed_bottom_dock(group, cx);

        h_flex()
            .id("tab-title")
            .flex_row_dir(cx)
            .justify_between()
            .h(px(30.))
            .py_2()
            .ps(rems(0.75), cx)
            .pe(rems(0.5), cx)
            .when(left_button.is_some(), |this| this.ps(rems(0.5), cx))
            .debug_selector(|| TITLE_SELECTOR.to_string())
            .when_some(title_style, |this, style| {
                this.bg(style.background).text_color(style.foreground)
            })
            .when(opens_dock, |this| {
                let area = self.shared.area().clone();
                this.on_click(move |_, window, cx| {
                    _ = area.update(cx, |area, cx| {
                        toggle_dock_by_user(area, DockPlacement::Bottom, window, cx)
                    });
                })
            })
            .when(has_leading, |this| {
                this.child(
                    h_flex()
                        .flex_shrink_0()
                        .me(rems(0.25), cx)
                        .gap_1()
                        .children(left_button)
                        .children(bottom_button),
                )
            })
            .child(
                div()
                    .id("tab")
                    .flex_1()
                    .min_w_16()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(panel_title(panel, window, cx))
                    .when_some(drag, |this, drag| {
                        this.on_drag(drag, {
                            let panel = panel.clone();
                            move |drag, offset, _, cx| {
                                cx.stop_propagation();
                                drag.set_drag_offset(offset);
                                cx.new(|_| DragPanelPreview {
                                    panel: panel.clone(),
                                    drag: drag.clone(),
                                })
                            }
                        })
                    }),
            )
            .children(handle.and_then(|handle| handle.title_suffix(window, cx)))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .ms(rems(0.25), cx)
                    .gap_1()
                    .children(self.render_toolbar(group, window, cx))
                    .children(right_button),
            )
            // The title row stands in for the tab strip, so a tab dropped on
            // it joins the group, as it would on the group's content. Its own
            // panel dropped back is ignored by base.
            .when(!collapsed && group.is_droppable(), |this| {
                this.drag_over::<DragPanel>(|this, _, _, cx| this.bg(cx.theme().tokens.drop_target))
                    .on_drop({
                        let group = group.clone();
                        move |drag: &DragPanel, window, cx| {
                            group.drop_panel(drag.clone(), None, true, window, cx);
                        }
                    })
                    .drag_over::<AnyDrag>(|this, _, _, cx| this.bg(cx.theme().tokens.drop_target))
                    .on_drop({
                        let group = group.clone();
                        move |item: &AnyDrag, window, cx| {
                            group.drop_item(item.clone(), None, window, cx);
                        }
                    })
            })
            .into_any_element()
    }

    /// The full tab bar.
    fn render_tabs(
        &self,
        group: &Rc<TabGroupContext>,
        visible: &[usize],
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let left_button = self.dock_toggle_button(DockPlacement::Left, group, cx);
        let bottom_button = self.dock_toggle_button(DockPlacement::Bottom, group, cx);
        let right_button = self.dock_toggle_button(DockPlacement::Right, group, cx);
        let has_leading = left_button.is_some() || bottom_button.is_some();
        let collapsed = group.is_collapsed();
        let opens_dock = collapsed && self.in_closed_bottom_dock(group, cx);
        // `ScrollHandle` indexes the strip's children in layout order, not
        // in tab order: a right-to-left bar reverses its tabs and lays the
        // trailing space out before them. `TabReveal::item` in `TabBar` maps
        // between the two the same way.
        let rtl = gpui_base::LayoutDirection::global(cx).is_rtl();

        let droppable = group.is_droppable();
        let tabs_count = group.panels().len();
        let active_ix = group.active_ix();
        let displayed = group.active_panel().map(|panel| panel.panel_id(cx));
        // `is_panel_closable` looks the panel up in the group, so asking it
        // once, for any closable panel, answers the group's part for all tabs.
        let closes_tabs = !collapsed
            && group
                .panels()
                .iter()
                .find(|panel| panel.closable(cx))
                .is_some_and(|panel| group.is_panel_closable(panel.panel_id(cx), cx));

        // Bring a newly displayed tab into view. The group owns selection now,
        // so the skin notices the change rather than being told about it.
        if self.last_active_ix.replace(Some(active_ix)) != Some(active_ix) {
            self.pending_reveal.set(Some(active_ix));
            self.reveal_frame_asked.set(false);
        }
        let pending_visible_ix = self.pending_reveal.get().and_then(|panel_ix| {
            let position = visible.iter().position(|ix| *ix == panel_ix);
            if position.is_none() {
                // The panel is no longer shown as a tab: nothing to reveal.
                self.pending_reveal.set(None);
                self.reveal_frame_asked.set(false);
            }
            position
        });
        if let Some(visible_ix) = pending_visible_ix {
            let item_ix = if rtl {
                // The trailing space (the bar's suffix) is laid out
                // before the reversed tabs, so both shift the child index.
                usize::from(!collapsed) + visible.len() - 1 - visible_ix
            } else {
                visible_ix
            };
            let viewport = self.scroll_handle.bounds();
            let done = match (rtl, self.scroll_handle.bounds_for_item(item_ix)) {
                // A tab wider than the strip cannot show both edges.
                // `ScrollHandle::scroll_to_item` aligns it at its left edge:
                // the start edge left to right, but the end edge right to
                // left, where the tab starts at its right edge. Show the
                // start edge instead, as a clicked tab does.
                (true, Some(tab)) if tab.size.width > viewport.size.width => {
                    let offset = (viewport.right() - tab.right())
                        .min(px(0.))
                        .max(-self.scroll_handle.max_offset().x);
                    self.scroll_handle
                        .set_offset(gpui::point(offset, self.scroll_handle.offset().y));
                    true
                }
                (true, None) if viewport.size.width == px(0.) => {
                    // Nothing has been laid out yet, so there is no edge to
                    // place. Ask for the frame that lays the strip out, once,
                    // and place it then.
                    if !self.reveal_frame_asked.replace(true) {
                        let view = window.current_view();
                        window.on_next_frame(move |_, cx| cx.notify(view));
                    }
                    false
                }
                _ => {
                    self.scroll_handle.scroll_to_item(item_ix);
                    true
                }
            };
            if done {
                self.pending_reveal.set(None);
                self.reveal_frame_asked.set(false);
            }
        }

        let variant = self.shared.tab_variant();
        // Only square `Tab` tabs butt against the button areas and share their
        // borders; any other variant gets a plain container.
        let joined = variant == TabVariant::Tab;

        TabBar::new("tab-bar")
            .with_variant(variant)
            .track_scroll(&self.scroll_handle)
            .menu_when_overflowing()
            .when(has_leading, |this| {
                this.prefix(
                    h_flex()
                        .items_center()
                        .top_0()
                        .h_full()
                        .when(joined, |this| {
                            this
                                // Overlap the first tab by 1px so their borders don't double up.
                                .inset_e(-px(1.), cx)
                                .border_e(px(1.), cx)
                                .border_b_1()
                                .border_color(cx.theme().border)
                                .bg(cx.theme().tokens.tab_bar)
                        })
                        .px_2()
                        .children(left_button)
                        .children(bottom_button),
                )
            })
            .children(
                visible
                    .iter()
                    .map(|&ix| {
                        let panel = &group.panels()[ix];
                        let panel_id = panel.panel_id(cx);
                        let can_close = closes_tabs && panel.closable(cx);
                        let handle = PanelHandle::of(panel);
                        let drag = tab_drag(group, ix, cx);
                        let selected = !collapsed && Some(panel_id) == displayed;

                        Tab::new()
                            .ix(ix)
                            .debug_selector(move || format!("{TAB_SELECTOR}-{ix}"))
                            .tab_bar_prefix(has_leading)
                            .map(|this| match handle.and_then(|handle| handle.tab_name(cx)) {
                                Some(tab_name) => this.label(tab_name),
                                // The title is an element, so the overflow
                                // menu draws one of its own.
                                None => this.child(panel_title(panel, window, cx)).menu_title({
                                    let panel = panel.clone();
                                    move |window, cx| panel_title(&panel, window, cx)
                                }),
                            })
                            .when(can_close, |this| {
                                let group = group.clone();
                                this.on_aux_click(move |event: &ClickEvent, window, cx| {
                                    if event.is_middle_click() {
                                        cx.stop_propagation();
                                        group.close(panel_id, window, cx);
                                    }
                                })
                            })
                            // Stop propagation so the close button closes by id
                            // without also selecting the tab.
                            .when(
                                can_close && self.shared.close_button_visible.get(),
                                |this| {
                                    // `Tab` keeps its secondary foreground; any
                                    // other variant takes the colour its own tab
                                    // text resolves to, so the icon stays visible
                                    // on a filled selected tab.
                                    let close_foreground = if joined {
                                        cx.theme().secondary_foreground
                                    } else {
                                        variant.foreground(selected, cx)
                                    };
                                    let label_padding = variant
                                        .inner_paddings(Size::default())
                                        .right
                                        .to_pixels(window.rem_size());
                                    this.suffix(
                                        Button::new(("close-tab", ix))
                                            .icon(IconName::Close)
                                            .accessibility_label(t!("Dock.Close"))
                                            .xsmall()
                                            // The regular ghost hover matches the
                                            // inactive tab bar background in the
                                            // default theme. Use a stronger theme
                                            // surface while keeping a transparent
                                            // idle background and no border.
                                            .custom(
                                                ButtonCustomVariant::new(cx)
                                                    .foreground(close_foreground)
                                                    .hover(*cx.theme().tokens.secondary_hover)
                                                    .active(*cx.theme().tokens.secondary_active),
                                            )
                                            // The 20px XS button has a 12px icon:
                                            // 4px inside plus 8px outside matches
                                            // the label's 12px leading padding.
                                            // Offset the label's own right
                                            // padding (12px on `Tab`) and the
                                            // tab's 4px gap so the text-to-icon
                                            // distance is also 12px.
                                            .ms(px(4.) - label_padding, cx)
                                            .me(rems(0.5), cx)
                                            .tab_stop(false)
                                            .debug_selector(|| CLOSE_BUTTON_SELECTOR.to_string())
                                            .on_click({
                                                let group = group.clone();
                                                move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    group.close(panel_id, window, cx);
                                                }
                                            }),
                                    )
                                },
                            )
                            // A collapsed group shows no tab as active: the
                            // strip is a way back in, not a selection. The
                            // comparison is against the panel on screen, not
                            // the stored index: a hidden displayed tab falls
                            // back to the first visible one.
                            .selected(selected)
                            .on_click({
                                let group = group.clone();
                                let area = self.shared.area().clone();
                                let last_active_ix = self.last_active_ix.clone();
                                move |_, window, cx| {
                                    // The tab bar reveals a clicked tab itself,
                                    // so the change must not snap it into view.
                                    last_active_ix.set(Some(ix));
                                    group.select_tab(ix, window, cx);

                                    // Clicking the strip of a collapsed bottom
                                    // dock is how it is opened again.
                                    if opens_dock {
                                        _ = area.update(cx, |area, cx| {
                                            toggle_dock_by_user(
                                                area,
                                                DockPlacement::Bottom,
                                                window,
                                                cx,
                                            )
                                        });
                                    }
                                }
                            })
                            // A collapsed group is a strip of tabs with no
                            // content, so there is nothing to rearrange in it.
                            .when(!collapsed, |this| {
                                this.when_some(drag, |this, drag| {
                                    this.on_drag(drag, {
                                        let panel = panel.clone();
                                        move |drag, offset, _, cx| {
                                            cx.stop_propagation();
                                            drag.set_drag_offset(offset);
                                            cx.new(|_| DragPanelPreview {
                                                panel: panel.clone(),
                                                drag: drag.clone(),
                                            })
                                        }
                                    })
                                })
                                .when(droppable, |this| {
                                    this.drag_over::<DragPanel>(|this, _, _, cx| {
                                        this.rounded_s(px(0.), cx)
                                            .border_s(px(2.), cx)
                                            .border_e(px(0.), cx)
                                            .border_color(cx.theme().drag_border)
                                    })
                                    .on_drop({
                                        let group = group.clone();
                                        move |drag: &DragPanel, window, cx| {
                                            group.drop_panel(
                                                drag.clone(),
                                                Some(ix),
                                                true,
                                                window,
                                                cx,
                                            );
                                        }
                                    })
                                    .drag_over::<AnyDrag>(|this, _, _, cx| {
                                        this.rounded_s(px(0.), cx)
                                            .border_s(px(2.), cx)
                                            .border_e(px(0.), cx)
                                            .border_color(cx.theme().drag_border)
                                    })
                                    .on_drop({
                                        let group = group.clone();
                                        move |item: &AnyDrag, window, cx| {
                                            group.drop_item(item.clone(), None, window, cx);
                                        }
                                    })
                                })
                            })
                    })
                    .collect::<Vec<_>>(),
            )
            .last_empty_space(
                // Empty space so a panel can be moved past the last tab.
                // Stretch rather than `h_full`: the tab row's height comes
                // from its tabs, and a percentage of that indefinite height
                // resolves to zero, which leaves no strip to drop on.
                div()
                    .id("tab-bar-empty-space")
                    .self_stretch()
                    .flex_grow_1()
                    .min_w_16()
                    .when(droppable, |this| {
                        this.drag_over::<DragPanel>(|this, _, _, cx| {
                            this.bg(cx.theme().tokens.drop_target)
                        })
                        .on_drop({
                            let group = group.clone();
                            let node = group.node();
                            move |drag: &DragPanel, window, cx| {
                                // A panel dropped past its own last tab lands
                                // in the final slot; one from elsewhere is
                                // appended. Either way it becomes active, as
                                // on a tab or the title row.
                                let ix = (drag.source() == node).then(|| tabs_count - 1);
                                group.drop_panel(drag.clone(), ix, true, window, cx);
                            }
                        })
                        .drag_over::<AnyDrag>(|this, _, _, cx| {
                            this.bg(cx.theme().tokens.drop_target)
                        })
                        .on_drop({
                            let group = group.clone();
                            move |item: &AnyDrag, window, cx| {
                                group.drop_item(item.clone(), None, window, cx);
                            }
                        })
                    }),
            )
            .when(!collapsed, |this| {
                let title_suffix = group
                    .active_panel()
                    .and_then(PanelHandle::of)
                    .and_then(|handle| handle.title_suffix(window, cx));
                let toolbar = self.render_toolbar(group, window, cx);
                // The suffix stays even when empty: its presence keeps the
                // drop target past the last tab. Without controls it draws
                // no divider and takes no room.
                let has_controls =
                    title_suffix.is_some() || toolbar.is_some() || right_button.is_some();
                this.suffix(
                    h_flex()
                        .items_center()
                        .top_0()
                        .inset_e(px(0.), cx)
                        .h_full()
                        .when(joined, |this| {
                            this.border_b_1()
                                .border_color(cx.theme().border)
                                .bg(cx.theme().tokens.tab_bar)
                        })
                        .when(has_controls, |this| {
                            this.px_2().when(joined, |this| this.border_s(px(1.), cx))
                        })
                        .gap_1()
                        .children(title_suffix)
                        .children(toolbar)
                        .children(right_button)
                        .debug_selector(|| TAB_BAR_SUFFIX_SELECTOR.to_string()),
                )
            })
            .into_any_element()
    }
}

impl TabGroupRenderer for TabGroupSkin {
    fn frame(&self, group: &TabGroupContext, _: &mut Window, cx: &mut App) -> Stateful<Div> {
        let control = zoom_control(group, cx);

        // The column, the fill and the clip are base's now, applied around
        // this. What is left is the background and the two actions.
        div()
            .id("tab-panel")
            .bg(cx.theme().tokens.background)
            // A collapsed group is a strip of tabs with no content, and the
            // actions act on content. The old dock gated them the same way.
            .when(!group.is_collapsed(), |this| {
                let group = Rc::new(group.clone());
                this.on_action({
                    let group = group.clone();
                    move |_: &ToggleZoom, window, cx| {
                        // The affordance decides the control, so a panel that
                        // offers none is not zoomed *in* by the keybinding
                        // either. Zooming out is never refused: a panel that
                        // stopped offering the control while zoomed would
                        // otherwise strand the user with no way back.
                        if !group.is_zoomed() && control.is_none() {
                            return;
                        }
                        group.toggle_zoom(window, cx);
                    }
                })
                .on_action(move |_: &ClosePanel, window, cx| {
                    let Some(panel) = group.active_panel() else {
                        return;
                    };
                    let panel = panel.panel_id(cx);
                    group.close(panel, window, cx);
                })
            })
    }

    fn content_frame(
        &self,
        group: &TabGroupContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let visible = group
            .panels()
            .iter()
            .filter(|panel| panel.visible(cx))
            .take(2)
            .count();
        let padded = self.draws_tab_strip(visible)
            && group
                .active_panel()
                .and_then(PanelHandle::of)
                .is_none_or(|handle| handle.inner_padding(cx));

        // The fill and the collapsed-group exception are base's; the padding
        // is this skin's, and is the only reason this hook is implemented.
        div().id("active-panel").when(padded, |this| this.pt_2())
    }

    fn render_tab_bar(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let visible: Vec<usize> = group
            .panels()
            .iter()
            .enumerate()
            .filter(|(_, panel)| panel.visible(cx))
            .map(|(ix, _)| ix)
            .collect();

        if self.draws_tab_strip(visible.len()) {
            return self.render_tabs(&Rc::new(group.clone()), &visible, window, cx);
        }
        let [ix] = *visible.as_slice() else {
            return Empty.into_any_element();
        };
        // A panel that draws its own chrome declines the title bar.
        if PanelHandle::of(&group.panels()[ix]).is_some_and(|handle| !handle.title_bar(cx)) {
            return Empty.into_any_element();
        }
        self.render_title(&Rc::new(group.clone()), ix, window, cx)
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        group: &TabGroupContext,
        window: &mut Window,
        _: &mut App,
    ) -> AnyElement {
        if group.is_collapsed() {
            return Empty.into_any_element();
        }

        div()
            .id("tab-content")
            .overflow_y_scroll()
            .overflow_x_hidden()
            .flex_1()
            .child(cached_unless_a11y(
                panel,
                StyleRefinement::default().absolute().size_full(),
                window,
            ))
            .into_any_element()
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let to = indicator.to();
        // The placeholder chases the drop it would land in. Its rect was
        // previously replayed from the drag source on every epoch, so crossing
        // several drop zones in one drag restarted the walk at each one; the
        // springs carry it through instead, and the element no longer needs an
        // outer frame to hold the destination while an inner one walks to it.
        let id = "drop-placeholder";
        let placeholder_spring = cx.theme().motion_tokens().spring_move.with_epsilon(0.5);
        let left = spring((id, "left"), to.origin().x, placeholder_spring, window, cx);
        let top = spring((id, "top"), to.origin().y, placeholder_spring, window, cx);
        let width = spring(
            (id, "width"),
            to.size().width,
            placeholder_spring,
            window,
            cx,
        );
        let height = spring(
            (id, "height"),
            to.size().height,
            placeholder_spring,
            window,
            cx,
        );

        Some(
            div()
                .absolute()
                .bg(cx.theme().tokens.drop_target)
                .left(left)
                .top(top)
                .w(width)
                .h(height)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        sync::Arc,
    };

    use gpui::{
        Entity, EventEmitter, FocusHandle, Focusable, Modifiers, MouseButton, Pixels,
        TestAppContext, VisualTestContext,
    };
    use gpui_base::dock::{DockArea, DockAreaRenderer, DockLayout, DockPlacement, PanelEvent};

    use super::*;
    use crate::{
        dock::{
            DockSkin, Panel, panel_handle,
            test_support::{HideableProbe, MeasuredProbe},
        },
        menu::PopupMenuItem,
    };

    struct Probe {
        focus_handle: FocusHandle,
    }

    impl Probe {
        fn new(cx: &mut App) -> Entity<Self> {
            cx.new(|cx| Self {
                focus_handle: cx.focus_handle(),
            })
        }
    }

    impl gpui_base::dock::Panel for Probe {
        fn panel_name(&self) -> &'static str {
            "Probe"
        }
    }

    impl Panel for Probe {}
    impl EventEmitter<PanelEvent> for Probe {}

    impl Focusable for Probe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// Draws nothing, but runs the real gates the skin's tab bar runs and
    /// records what they decided for every group it was asked to draw.
    #[derive(Default)]
    struct Recorded {
        /// One entry per tab: whether its tab would start a drag.
        draggable: Vec<bool>,
    }

    struct Recorder {
        log: Rc<RefCell<Recorded>>,
    }

    impl TabGroupRenderer for Recorder {
        fn render_tab_bar(
            &self,
            group: &TabGroupContext,
            _: &mut Window,
            cx: &mut App,
        ) -> AnyElement {
            let mut log = self.log.borrow_mut();
            for ix in 0..group.panels().len() {
                log.draggable.push(tab_drag(group, ix, cx).is_some());
            }
            Empty.into_any_element()
        }
    }

    impl DockAreaRenderer for Recorder {
        fn frame(&self, _: &mut Window, _: &mut App) -> Stateful<Div> {
            div().id("recorder").size_full()
        }

        fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
            Rc::new(Recorder {
                log: self.log.clone(),
            })
        }
    }

    fn recording_area(
        cx: &mut TestAppContext,
    ) -> (
        Entity<DockArea>,
        Rc<RefCell<Recorded>>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let log = Rc::new(RefCell::new(Recorded::default()));
        let renderer = Rc::new(Recorder { log: log.clone() });
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(renderer)
        });
        (area, log, cx)
    }

    /// The gate carried forward from the old `TabPanel::render`, which wrapped
    /// `on_drag` in `.when(state.draggable, ..)`. Base does not enforce it:
    /// `TabGroupContext::drag_panel` answers for any tab in range.
    #[gpui::test]
    fn the_last_group_in_a_dock_offers_no_drag(cx: &mut TestAppContext) {
        let (area, log, cx) = recording_area(cx);

        cx.update(|window, cx| {
            let layout = DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        cx.run_until_parked();
        log.borrow_mut().draggable.clear();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        assert_eq!(
            log.borrow().draggable,
            vec![false],
            "the only visible panel in the dock has nowhere to go, so its tab \
             must not start a drag"
        );
    }

    #[gpui::test]
    fn a_group_beside_another_offers_a_drag(cx: &mut TestAppContext) {
        let (area, log, cx) = recording_area(cx);

        cx.update(|window, cx| {
            let layout = DockLayout::h_split()
                .child(
                    DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx),
                    None,
                )
                .child(
                    DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx),
                    None,
                );
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        cx.run_until_parked();
        log.borrow_mut().draggable.clear();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        assert_eq!(
            log.borrow().draggable,
            vec![true, true],
            "each group has somewhere to go, so both tabs start a drag"
        );
    }

    /// A panel that allows zooming and asks for the control in the toolbar.
    /// `Probe`'s default is `PanelControl::Menu`, which draws no button.
    struct ToolbarZoomProbe {
        focus_handle: FocusHandle,
    }

    impl ToolbarZoomProbe {
        fn new(cx: &mut App) -> Entity<Self> {
            cx.new(|cx| Self {
                focus_handle: cx.focus_handle(),
            })
        }
    }

    impl gpui_base::dock::Panel for ToolbarZoomProbe {
        fn panel_name(&self) -> &'static str {
            "ToolbarZoomProbe"
        }
    }

    impl Panel for ToolbarZoomProbe {
        fn zoom_control(&self, _: &App) -> Option<PanelControl> {
            Some(PanelControl::Toolbar)
        }
    }

    impl EventEmitter<PanelEvent> for ToolbarZoomProbe {}

    impl Focusable for ToolbarZoomProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for ToolbarZoomProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// A panel that offers no zoom control but leaves base's `zoomable`
    /// default alone. Withholding the control is meant to be enough.
    struct NoControlProbe {
        focus_handle: FocusHandle,
    }

    impl NoControlProbe {
        fn new(cx: &mut App) -> Entity<Self> {
            cx.new(|cx| Self {
                focus_handle: cx.focus_handle(),
            })
        }
    }

    impl gpui_base::dock::Panel for NoControlProbe {
        fn panel_name(&self) -> &'static str {
            "NoControlProbe"
        }
    }

    impl Panel for NoControlProbe {
        fn zoom_control(&self, _: &App) -> Option<PanelControl> {
            None
        }
    }

    impl EventEmitter<PanelEvent> for NoControlProbe {}

    impl Focusable for NoControlProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for NoControlProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// A panel that says "never zoom" in base's half but still names a place
    /// for the control in this crate's half.
    struct UnzoomableProbe {
        focus_handle: FocusHandle,
    }

    impl gpui_base::dock::Panel for UnzoomableProbe {
        fn panel_name(&self) -> &'static str {
            "UnzoomableProbe"
        }

        fn zoomable(&self, _: &App) -> bool {
            false
        }
    }

    impl Panel for UnzoomableProbe {
        fn zoom_control(&self, _: &App) -> Option<PanelControl> {
            Some(PanelControl::Toolbar)
        }
    }

    impl EventEmitter<PanelEvent> for UnzoomableProbe {}

    impl Focusable for UnzoomableProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for UnzoomableProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// Draw one panel through the real [`DockSkin`] and report whether its tab
    /// bar offered a zoom control.
    ///
    /// The real skin, not a recorder: the bug this guards is `render_toolbar`
    /// asking only half the question, so a test that calls `zoom_control`
    /// itself would pass with the bug in place.
    fn drew_zoom_control(
        cx: &mut TestAppContext,
        panel: impl FnOnce(&mut App) -> Arc<dyn gpui_base::dock::PanelView>,
    ) -> bool {
        cx.update(|cx| {
            crate::init(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        cx.update(|window, cx| {
            let layout = DockLayout::tabs().panel_view(panel(cx), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.debug_bounds(ZOOM_CONTROL_SELECTOR).is_some()
    }

    /// The two halves of the old `zoomable()` can now disagree, and base is
    /// the one that decides. A control drawn against base's refusal is dead:
    /// pressing it does nothing.
    #[gpui::test]
    fn a_panel_base_will_not_zoom_gets_no_zoom_control(cx: &mut TestAppContext) {
        let drew = drew_zoom_control(cx, |cx| {
            panel_handle(cx.new(|cx| UnzoomableProbe {
                focus_handle: cx.focus_handle(),
            }))
        });

        assert!(
            !drew,
            "the panel names a place for the control, but base refuses the zoom"
        );
    }

    /// The other half: a panel that allows zoom and asks for a toolbar control
    /// gets one drawn. Without this the test above would also pass a skin that
    /// never draws a zoom control at all.
    #[gpui::test]
    fn a_zoomable_panel_gets_its_zoom_control(cx: &mut TestAppContext) {
        let drew = drew_zoom_control(cx, |cx| panel_handle(ToolbarZoomProbe::new(cx)));

        assert!(
            drew,
            "a zoomable panel asking for a toolbar control gets one"
        );
    }

    /// What a [`MenuProbe`] adds to the ellipsis menu.
    #[derive(Clone, Copy)]
    enum MenuEntries {
        Nothing,
        Enabled,
        /// Only a label and a disabled item: nothing to choose.
        Inert,
    }

    /// A panel whose zoom control and own menu entries are set per test.
    struct MenuProbe {
        focus_handle: FocusHandle,
        zoom: Option<PanelControl>,
        entries: MenuEntries,
    }

    impl MenuProbe {
        fn new(zoom: Option<PanelControl>, entries: MenuEntries, cx: &mut App) -> Entity<Self> {
            cx.new(|cx| Self {
                focus_handle: cx.focus_handle(),
                zoom,
                entries,
            })
        }
    }

    impl gpui_base::dock::Panel for MenuProbe {
        fn panel_name(&self) -> &'static str {
            "MenuProbe"
        }
    }

    impl Panel for MenuProbe {
        fn zoom_control(&self, _: &App) -> Option<PanelControl> {
            self.zoom
        }

        fn dropdown_menu(
            &mut self,
            menu: PopupMenu,
            _: &mut Window,
            _: &mut Context<Self>,
        ) -> PopupMenu {
            match self.entries {
                MenuEntries::Nothing => menu,
                MenuEntries::Enabled => menu.menu("Info", Box::new(ToggleZoom)),
                MenuEntries::Inert => {
                    menu.label("Info")
                        .menu_with_disabled("Later", Box::new(ToggleZoom), true)
                }
            }
        }
    }

    impl EventEmitter<PanelEvent> for MenuProbe {}

    impl Focusable for MenuProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for MenuProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// Draw `layout` through the real [`DockSkin`] and report whether any tab
    /// bar drew the ellipsis menu button.
    fn drew_menu_button(
        cx: &mut TestAppContext,
        layout: impl FnOnce(&mut App) -> DockLayout,
    ) -> bool {
        draw_menu_layout(cx, layout)
            .debug_bounds(MENU_BUTTON_SELECTOR)
            .is_some()
    }

    fn draw_menu_layout(
        cx: &mut TestAppContext,
        layout: impl FnOnce(&mut App) -> DockLayout,
    ) -> &mut VisualTestContext {
        cx.update(|cx| {
            crate::init(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        cx.update(|window, cx| {
            let layout = layout(cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx
    }

    /// One group holding one panel. It is the dock's last panel, so the group
    /// cannot close it.
    fn lone_menu_probe(
        zoom: Option<PanelControl>,
        entries: MenuEntries,
    ) -> impl FnOnce(&mut App) -> DockLayout {
        move |cx| DockLayout::tabs().panel_view(panel_handle(MenuProbe::new(zoom, entries, cx)), cx)
    }

    #[gpui::test]
    fn a_menu_with_nothing_to_choose_draws_no_button(cx: &mut TestAppContext) {
        let drew = drew_menu_button(
            cx,
            lone_menu_probe(Some(PanelControl::Toolbar), MenuEntries::Nothing),
        );

        assert!(
            !drew,
            "zoom is in the toolbar, the panel cannot be closed and adds nothing"
        );
    }

    #[gpui::test]
    fn a_menu_of_inert_entries_draws_no_button(cx: &mut TestAppContext) {
        let drew = drew_menu_button(cx, lone_menu_probe(None, MenuEntries::Inert));

        assert!(
            !drew,
            "a label and a disabled item give the user nothing to choose"
        );
    }

    #[gpui::test]
    fn a_panel_with_its_own_entries_draws_the_button(cx: &mut TestAppContext) {
        let drew = drew_menu_button(
            cx,
            lone_menu_probe(Some(PanelControl::Toolbar), MenuEntries::Enabled),
        );

        assert!(drew, "the panel's own entry needs the menu");
    }

    /// The ellipsis is an icon-only button with no tooltip, so a screen reader
    /// has nothing but the name the tab bar gives it.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn the_menu_button_is_named_for_assistive_technology(cx: &mut TestAppContext) {
        let cx = draw_menu_layout(
            cx,
            lone_menu_probe(Some(PanelControl::Toolbar), MenuEntries::Enabled),
        );
        let button = cx
            .update(|window, _| {
                gpui_base::test_support::find_all(window, &[], &gpui::ElementId::from("menu"))
                    .into_iter()
                    .find(|node| node.role() == Some(gpui::Role::Button))
            })
            .expect("a panel with its own entries draws the menu button");
        let expected = t!("Dock.Panel Menu").to_string();
        assert_eq!(button.label(), Some(expected.as_str()));
        assert_eq!(button.description(), None);
        assert_ne!(
            t!("Dock.Panel Menu", locale = "zh-CN"),
            t!("Dock.Panel Menu", locale = "en"),
            "the name is translated"
        );
    }

    #[gpui::test]
    fn zoom_in_the_menu_draws_the_button(cx: &mut TestAppContext) {
        let drew = drew_menu_button(
            cx,
            lone_menu_probe(Some(PanelControl::Menu), MenuEntries::Nothing),
        );

        assert!(drew, "zoom is offered from the menu");
    }

    #[gpui::test]
    fn a_closable_panel_draws_the_button(cx: &mut TestAppContext) {
        let drew = drew_menu_button(cx, |cx| {
            DockLayout::h_split()
                .child(
                    DockLayout::tabs().panel_view(
                        panel_handle(MenuProbe::new(None, MenuEntries::Nothing, cx)),
                        cx,
                    ),
                    None,
                )
                .child(
                    DockLayout::tabs().panel_view(
                        panel_handle(MenuProbe::new(None, MenuEntries::Nothing, cx)),
                        cx,
                    ),
                    None,
                )
        });

        assert!(
            drew,
            "a group beside another can close its panel from the menu"
        );
    }

    /// The width of the tab bar's trailing controls for two plain panels in
    /// one group, with the layout locked or not.
    fn tab_bar_suffix_width(cx: &mut TestAppContext, locked: bool) -> Pixels {
        cx.update(|cx| {
            crate::init(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        cx.update(|window, cx| {
            let layout = DockLayout::tabs()
                .panel_view(
                    panel_handle(MenuProbe::new(None, MenuEntries::Nothing, cx)),
                    cx,
                )
                .panel_view(
                    panel_handle(MenuProbe::new(None, MenuEntries::Nothing, cx)),
                    cx,
                );
            area.update(cx, |area, cx| {
                area.set_center(layout, window, cx);
                area.set_locked(locked, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.debug_bounds(TAB_BAR_SUFFIX_SELECTOR)
            .expect("a tab bar keeps its suffix")
            .size
            .width
    }

    #[gpui::test]
    fn a_tab_bar_without_controls_draws_no_divider(cx: &mut TestAppContext) {
        assert_eq!(
            tab_bar_suffix_width(cx, true),
            px(0.),
            "locked, no zoom, no entries: nothing to separate"
        );
    }

    #[gpui::test]
    fn a_tab_bar_with_controls_keeps_its_divider(cx: &mut TestAppContext) {
        assert!(
            tab_bar_suffix_width(cx, false) > px(0.),
            "unlocked, the group can close its panel from the menu"
        );
    }

    /// The labels of the menu's items, in order.
    fn menu_labels(menu: &PopupMenu) -> Vec<String> {
        menu.menu_items
            .iter()
            .filter_map(|item| match item {
                PopupMenuItem::Item { label, .. } => Some(label.to_string()),
                _ => None,
            })
            .collect()
    }

    /// Zoom is listed only when the panel puts it in the menu; a panel that
    /// puts it in the toolbar or offers none gets no disabled leftover.
    #[gpui::test]
    fn the_menu_lists_zoom_only_when_the_panel_puts_it_there(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let (_, cx) = cx.add_window_view(|_, cx| Probe {
            focus_handle: cx.focus_handle(),
        });

        cx.update(|window, cx| {
            let menu = panel_menu(PopupMenu::new(cx), None, false, false, true, window, cx);
            assert_eq!(menu_labels(&menu), vec![t!("Dock.Close").to_string()]);

            let menu = panel_menu(PopupMenu::new(cx), None, false, false, false, window, cx);
            assert!(menu.is_empty(), "no zoom, no close, no entries");

            let menu = panel_menu(PopupMenu::new(cx), None, true, true, true, window, cx);
            assert_eq!(
                menu_labels(&menu),
                vec![
                    t!("Dock.Zoom Out").to_string(),
                    t!("Dock.Close").to_string()
                ]
            );
        });
    }

    /// The centre and the bottom dock share the centre column, and both get
    /// height.
    ///
    /// `DockSkin::center_frame` is a flex column holding the centre's root
    /// split and the bottom dock, and the centre's split frame sits between
    /// them. This pins that the frame carries a size at all: strip
    /// `split_frame` of both `size_full` and `flex_1` and every panel here
    /// measures zero. It does not pin *which* of the two does the work —
    /// either alone passes.
    #[gpui::test]
    fn the_centre_and_the_bottom_dock_share_the_column(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let centre = Rc::new(Cell::new(px(0.)));
        let bottom = Rc::new(Cell::new(px(0.)));
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        let (centre_probe, bottom_probe) = (centre.clone(), bottom.clone());
        cx.update(|window, cx| {
            let centre_panel = MeasuredProbe::new(centre_probe, cx);
            let bottom_panel = MeasuredProbe::new(bottom_probe, cx);
            area.update(cx, |area, cx| {
                // A split inside a split, so the *nested* `split_frame` — the
                // one that sits inside a `resizable_panel` — is exercised too,
                // not only the centre's root.
                area.set_center(
                    DockLayout::v_split().child(
                        DockLayout::h_split().child(
                            DockLayout::tabs().panel_view(panel_handle(centre_panel), cx),
                            None,
                        ),
                        None,
                    ),
                    window,
                    cx,
                );
                area.set_dock(
                    DockPlacement::Bottom,
                    DockLayout::tabs().panel_view(panel_handle(bottom_panel), cx),
                    window,
                    cx,
                );
                area.set_dock_size(DockPlacement::Bottom, px(200.), window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let window_height = cx.update(|window, _| window.viewport_size().height);
        assert!(
            centre.get() > px(0.),
            "the centre panel must receive height; it got {:?}",
            centre.get()
        );
        assert!(
            bottom.get() > px(0.),
            "the bottom dock's panel must receive height; it got {:?}",
            bottom.get()
        );
        assert!(
            centre.get() < window_height - px(150.),
            "the centre must give the 200px bottom dock its share; the centre \
             got {:?} of {window_height:?}",
            centre.get()
        );
    }

    /// Whichever slots of a split are hidden, the drawn ones fill it.
    ///
    /// `render_node` pins every slot but one to a fixed size and lets the
    /// remaining one absorb whatever the container has spare. Picking that
    /// slot by tree position alone picks a hidden one whenever the trailing
    /// container's panels are all hidden — nothing draws there, nothing
    /// grows, and the split stops short of its frame, showing a band of the
    /// frame's own background under the last visible panel. Hiding a slot is
    /// an everyday event: a panel that is only meaningful for some symbols
    /// answers `visible` with `false` for the rest.
    ///
    /// Every subset is covered because the defect is positional: only the
    /// cases that hide the trailing slot fail, and a test that hid one fixed
    /// slot would pass against a fix that only special-cased that slot.
    #[gpui::test]
    fn a_split_fills_its_container_whichever_slots_are_hidden(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let heights: Vec<Rc<Cell<Pixels>>> = (0..3).map(|_| Rc::new(Cell::new(px(0.)))).collect();
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        let slots = heights.clone();
        let probes = cx.update(|window, cx| {
            let probes: Vec<_> = slots
                .iter()
                .map(|height| HideableProbe::new(height.clone(), cx))
                .collect();
            area.update(cx, |area, cx| {
                area.set_dock(
                    DockPlacement::Right,
                    probes.iter().zip([260., 320., 200.]).fold(
                        DockLayout::v_split(),
                        |split, (probe, size)| {
                            split.child(
                                DockLayout::tabs().panel_view(panel_handle(probe.clone()), cx),
                                Some(px(size)),
                            )
                        },
                    ),
                    window,
                    cx,
                );
                area.set_dock_size(DockPlacement::Right, px(380.), window, cx);
            });
            probes
        });
        cx.run_until_parked();
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, _| window.refresh());
            cx.update(|window, cx| crate::test_redraw(window, cx));
            cx.update(|window, cx| crate::test_redraw(window, cx));
        };
        draw(cx);

        let dock_height = cx.update(|window, _| window.viewport_size().height);
        // Each slot spends a tab bar out of its height and the probe under it
        // measures the rest, so the drawn slots account for the whole dock
        // once one tab bar per drawn slot is added back.
        let drawn: Pixels = heights.iter().map(|height| height.get()).sum();
        let bar = (dock_height - drawn) / 3.;
        assert!(
            bar > px(0.) && bar < px(60.),
            "the three slots fill the dock to begin with, one tab bar each; \
             that leaves {bar:?} per slot of {dock_height:?}"
        );

        // Every subset except "all three hidden", which gives the whole node
        // up to *its* parent and so has no container of its own to fill.
        for hidden in 1..0b111u8 {
            let shown = (0..3).filter(|slot| hidden & (1 << slot) == 0);
            cx.update(|_, cx| {
                for (slot, probe) in probes.iter().enumerate() {
                    // A sentinel, so a slot that stopped drawing is not read
                    // as one that kept the height it had.
                    heights[slot].set(px(-1.));
                    probe.update(cx, |probe, cx| {
                        probe.set_visible(hidden & (1 << slot) == 0, cx)
                    });
                }
            });
            cx.run_until_parked();
            draw(cx);

            let mut count = 0;
            let mut total = px(0.);
            for slot in shown {
                assert_ne!(
                    heights[slot].get(),
                    px(-1.),
                    "hiding {hidden:03b}: slot {slot} is shown and must draw"
                );
                count += 1;
                total += heights[slot].get();
            }
            let empty = dock_height - total - bar * count as f32;
            assert!(
                empty.abs() < px(1.),
                "hiding {hidden:03b}: the drawn slots must take the hidden \
                 ones' space between them; they left {empty:?} of \
                 {dock_height:?} empty"
            );
        }
    }

    /// The old dock installed `ToggleZoom` and `ClosePanel` on the tab panel
    /// itself; base installs neither, so the skin's `frame` is the only place
    /// the keybindings reach.
    #[gpui::test]
    fn the_zoom_action_reaches_the_group_through_the_skin(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        let panel = cx.update(|window, cx| {
            let panel = Probe::new(cx);
            let layout = DockLayout::tabs().panel_view(panel_handle(panel.clone()), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            panel
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            panel.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        assert_eq!(cx.read(|cx| area.read(cx).is_zoomed()), false);
        cx.dispatch_action(ToggleZoom);
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| area.read(cx).is_zoomed()),
            true,
            "the skin's frame is what carries the ToggleZoom handler"
        );

        cx.dispatch_action(ToggleZoom);
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| area.read(cx).is_zoomed()), false);
    }

    /// Withholding the control withholds the whole affordance, keybinding
    /// included. The two halves of the zoom question are asked in one place —
    /// the skin's `frame` — so a doc claiming the action gets through anyway
    /// would send a panel author looking for a second switch that does not
    /// exist.
    #[gpui::test]
    fn the_zoom_action_refuses_a_panel_that_offers_no_control(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        let panel = cx.update(|window, cx| {
            let panel = NoControlProbe::new(cx);
            let layout = DockLayout::tabs().panel_view(panel_handle(panel.clone()), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            panel
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            panel.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        cx.dispatch_action(ToggleZoom);
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| area.read(cx).is_zoomed()),
            false,
            "no control means no zoom, however the zoom was asked for"
        );
    }

    /// The tab group's own frame has to be a flex column.
    ///
    /// gpui's default display is Block, and block layout ignores a child's
    /// `flex_grow`. With a plain `div()` frame the content region's `flex_1`
    /// does nothing, `#tab-content` sizes to its content, and its only child
    /// is the panel view positioned absolutely by `cached` — which
    /// contributes no content height. The whole chain resolves to zero and
    /// the dock draws a tab bar with nothing under it.
    ///
    /// This asserts a dimension, which the project's testing guidance
    /// discourages, because a zero-height content region is not a cosmetic
    /// difference: it is the panel not rendering at all, and no behavioral
    /// test in this crate can see it. `set_active` still fires, the layout
    /// still round-trips, and the window still opens.
    #[gpui::test]
    fn the_panel_content_region_gets_the_height_below_the_tab_bar(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let height = Rc::new(Cell::new(px(0.)));
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        let measured = height.clone();
        cx.update(|window, cx| {
            let panel = MeasuredProbe::new(measured, cx);
            let layout = DockLayout::tabs().panel_view(panel_handle(panel), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let window_height = cx.update(|window, _| window.viewport_size().height);
        let content = height.get();
        assert!(
            content > px(0.),
            "the panel must receive height; it got {content:?} in a {window_height:?} window"
        );
        // The tab bar is 30px and the padded content region adds none for a
        // single tab, so the panel should get nearly the whole window.
        assert!(
            content > window_height - px(60.),
            "the panel should fill what the tab bar leaves; it got {content:?} \
             of {window_height:?}"
        );
    }

    /// A collapsed group is a strip of tabs with no content, and the actions
    /// act on content. The old `TabPanel::bind_actions` gated them the same
    /// way.
    ///
    /// The bottom dock, not a side one: a closed left or right dock draws
    /// nothing at all, so it would pass this whether or not the gate exists.
    #[gpui::test]
    fn a_collapsed_dock_ignores_the_zoom_action(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            let skin = DockSkin::new(cx);
            DockArea::new("skin", None, window, cx).with_renderer(skin)
        });

        let panel = cx.update(|window, cx| {
            let panel = Probe::new(cx);
            let layout = DockLayout::tabs().panel_view(panel_handle(panel.clone()), cx);
            area.update(cx, |area, cx| {
                area.set_dock(DockPlacement::Bottom, layout, window, cx);
                area.toggle_dock(DockPlacement::Bottom, window, cx);
            });
            panel
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            panel.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        cx.dispatch_action(ToggleZoom);
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| area.read(cx).is_zoomed()),
            false,
            "a collapsed group installs no action handler"
        );
    }

    /// A panel that carries its own chrome declines the one-panel title bar
    /// and gets the whole group.
    #[gpui::test]
    fn a_panel_without_a_title_bar_gets_the_whole_group(cx: &mut TestAppContext) {
        struct Chromeless {
            focus_handle: FocusHandle,
            height: Rc<Cell<Pixels>>,
        }

        impl gpui_base::dock::Panel for Chromeless {
            fn panel_name(&self) -> &'static str {
                "Chromeless"
            }
        }

        impl Panel for Chromeless {
            fn title_bar(&self, _: &App) -> bool {
                false
            }
        }

        impl EventEmitter<PanelEvent> for Chromeless {}

        impl Focusable for Chromeless {
            fn focus_handle(&self, _: &App) -> FocusHandle {
                self.focus_handle.clone()
            }
        }

        impl Render for Chromeless {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let height = self.height.clone();
                div()
                    .size_full()
                    .on_prepaint(move |bounds, _, _| height.set(bounds.size.height))
            }
        }

        cx.update(|cx| crate::init(cx));

        let measure = |cx: &mut TestAppContext, chromeless: bool| -> Pixels {
            let height = Rc::new(Cell::new(px(0.)));
            let (area, cx) = cx.add_window_view(|window, cx| {
                let skin = DockSkin::new(cx);
                DockArea::new("skin", None, window, cx).with_renderer(skin)
            });
            let measured = height.clone();
            cx.update(|window, cx| {
                let panel: Arc<dyn gpui_base::dock::PanelView> = if chromeless {
                    panel_handle(cx.new(|cx| Chromeless {
                        focus_handle: cx.focus_handle(),
                        height: measured,
                    }))
                } else {
                    panel_handle(MeasuredProbe::new(measured, cx))
                };
                let layout = DockLayout::tabs().panel_view(panel, cx);
                area.update(cx, |area, cx| area.set_center(layout, window, cx));
            });
            cx.run_until_parked();
            cx.update(|window, cx| crate::test_redraw(window, cx));
            height.get()
        };

        let with_title = measure(cx, false);
        let without = measure(cx, true);
        assert!(with_title > px(0.), "the probe must have been drawn");
        assert_eq!(
            without,
            with_title + px(30.),
            "the 30px the title bar took go to the panel instead"
        );
    }

    /// The content region is padded below a tab strip and not below a title
    /// row, so the padding follows what the header draws — the visible panels
    /// and the panel style — not how many panels the group holds.
    #[gpui::test]
    fn content_padding_follows_the_tab_strip(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));

        // The height the first panel gets in a group of `count` panels, the
        // ones after it hidden when `hide_rest` is set.
        let measure =
            |cx: &mut TestAppContext, style: PanelStyle, count: usize, hide_rest: bool| {
                let height = Rc::new(Cell::new(px(0.)));
                let mut skin = None;
                let (area, cx) = cx.add_window_view(|window, cx| {
                    let this = DockSkin::new(cx);
                    skin = Some(this.clone());
                    DockArea::new("skin", None, window, cx).with_renderer(this)
                });
                let measured = height.clone();
                cx.update(|window, cx| {
                    skin.expect("built with the area")
                        .set_panel_style(style, cx);
                    let first = panel_handle(MeasuredProbe::new(measured, cx));
                    let layout =
                        (1..count).fold(DockLayout::tabs().panel_view(first, cx), |layout, _| {
                            let rest = HideableProbe::new(Rc::new(Cell::new(px(0.))), cx);
                            rest.update(cx, |rest, cx| rest.set_visible(!hide_rest, cx));
                            layout.panel_view(panel_handle(rest), cx)
                        });
                    area.update(cx, |area, cx| area.set_center(layout, window, cx));
                });
                cx.run_until_parked();
                cx.update(|window, cx| crate::test_redraw(window, cx));
                height.get()
            };

        let title_row = measure(cx, PanelStyle::Auto, 1, false);
        let tab_strip = measure(cx, PanelStyle::Auto, 2, false);
        assert!(
            tab_strip > px(0.) && tab_strip < title_row,
            "a tab strip pads the content below it: {tab_strip:?} vs {title_row:?}"
        );
        assert_eq!(
            measure(cx, PanelStyle::TabBar, 1, false),
            tab_strip,
            "a lone panel drawn with a tab strip is padded like two"
        );
        assert_eq!(
            measure(cx, PanelStyle::Auto, 2, true),
            title_row,
            "a hidden panel leaves a title row, unpadded like a lone panel"
        );
    }

    /// Panel with a chosen `closable` that records whether it was made active.
    struct TabProbe {
        focus_handle: FocusHandle,
        closable: bool,
        activated: Rc<Cell<bool>>,
    }

    impl TabProbe {
        fn new(closable: bool, cx: &mut App) -> Entity<Self> {
            cx.new(|cx| Self {
                focus_handle: cx.focus_handle(),
                closable,
                activated: Rc::new(Cell::new(false)),
            })
        }
    }

    impl gpui_base::dock::Panel for TabProbe {
        fn panel_name(&self) -> &'static str {
            "TabProbe"
        }

        fn closable(&self, _: &App) -> bool {
            self.closable
        }

        fn set_active(&mut self, active: bool, _: &mut Window, _: &mut Context<Self>) {
            if active {
                self.activated.set(true);
            }
        }
    }

    impl Panel for TabProbe {}

    impl EventEmitter<PanelEvent> for TabProbe {}

    impl Focusable for TabProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for TabProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// Render a two-tab group through the real [`DockSkin`] for the close
    /// button tests. The first tab is the panel under test; the second is a
    /// non-closable filler (a lone panel draws no tab bar) that never draws a
    /// close button, so the probe is unambiguous.
    fn close_button_bar(
        cx: &mut TestAppContext,
        closable: bool,
        enabled: bool,
    ) -> &mut VisualTestContext {
        cx.update(|cx| crate::init(cx));
        let mut skin = None;
        let (area, cx) = cx.add_window_view(|window, cx| {
            let renderer = DockSkin::new(cx);
            skin = Some(renderer.clone());
            DockArea::new("skin", None, window, cx).with_renderer(renderer)
        });
        let skin = skin.expect("skin constructed with the area");
        if enabled {
            cx.update(|_, cx| skin.set_close_button_visible(true, cx));
        }
        cx.update(|window, cx| {
            let under_test = TabProbe::new(closable, cx);
            let filler = TabProbe::new(false, cx);
            let layout = DockLayout::tabs()
                .panel_view(panel_handle(under_test), cx)
                .panel_view(panel_handle(filler), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx
    }

    /// Whether the first tab drew a close button.
    fn drew_close_button(cx: &mut TestAppContext, closable: bool, enabled: bool) -> bool {
        let cx = close_button_bar(cx, closable, enabled);
        let button = cx.debug_bounds(CLOSE_BUTTON_SELECTOR);
        if enabled && closable {
            assert_eq!(
                button.as_ref().map(|bounds| bounds.size.width),
                Some(px(20.)),
                "the close button keeps the standard XS hover target"
            );
        }
        button.is_some()
    }

    /// A closable panel's tab carries a close (X) button.
    #[gpui::test]
    fn a_closable_panel_gets_a_close_button(cx: &mut TestAppContext) {
        assert!(
            drew_close_button(cx, true, true),
            "a closable panel's tab must draw a close button"
        );
    }

    /// A non-closable panel draws no close button (the gate is real).
    #[gpui::test]
    fn a_non_closable_panel_gets_no_close_button(cx: &mut TestAppContext) {
        assert!(
            !drew_close_button(cx, false, true),
            "a panel that reports itself non-closable must draw no close button"
        );
    }

    #[gpui::test]
    fn close_buttons_are_off_by_default(cx: &mut TestAppContext) {
        assert!(!drew_close_button(cx, true, false));
    }

    /// The X is an icon-only button, so a screen reader has nothing but the
    /// name the tab bar gives it.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_close_button_is_named_for_assistive_technology(cx: &mut TestAppContext) {
        let cx = close_button_bar(cx, true, true);
        let button = cx
            .update(|window, _| {
                gpui_base::test_support::find(
                    window,
                    &[],
                    &gpui::ElementId::from(("close-tab", 0usize)),
                )
            })
            .expect("a closable panel's tab draws a close button");
        let expected = t!("Dock.Close").to_string();
        assert_eq!(button.label(), Some(expected.as_str()));
    }

    #[gpui::test]
    fn close_button_visibility_updates_after_the_skin_setting_changes(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let mut skin = None;
        let (area, cx) = cx.add_window_view(|window, cx| {
            let renderer = DockSkin::new(cx);
            skin = Some(renderer.clone());
            DockArea::new("skin", None, window, cx).with_renderer(renderer)
        });
        let skin = skin.expect("skin constructed with the area");
        cx.update(|window, cx| {
            let panel = TabProbe::new(true, cx);
            let filler = TabProbe::new(false, cx);
            area.update(cx, |area, cx| {
                area.set_center(
                    DockLayout::tabs()
                        .panel_view(panel_handle(panel), cx)
                        .panel_view(panel_handle(filler), cx),
                    window,
                    cx,
                )
            });
        });

        for (visible, expected) in [(false, false), (true, true), (false, false)] {
            cx.update(|_, cx| skin.set_close_button_visible(visible, cx));
            cx.run_until_parked();
            cx.update(|window, cx| crate::test_redraw(window, cx));
            assert_eq!(cx.debug_bounds(CLOSE_BUTTON_SELECTOR).is_some(), expected);
        }
    }

    /// A two-tab group through the real [`DockSkin`], the second tab closable,
    /// with close buttons on. Returns the area, the skin, the closable panel's
    /// id and the flag its activation sets.
    fn variant_bar(
        cx: &mut TestAppContext,
    ) -> (
        Entity<DockArea>,
        Rc<DockSkin>,
        PanelId,
        Rc<Cell<bool>>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| crate::init(cx));
        let mut skin = None;
        let (area, cx) = cx.add_window_view(|window, cx| {
            let renderer = DockSkin::new(cx);
            skin = Some(renderer.clone());
            DockArea::new("skin", None, window, cx).with_renderer(renderer)
        });
        let skin = skin.expect("skin constructed with the area");
        cx.update(|_, cx| skin.set_close_button_visible(true, cx));
        let (closable_id, activated) = cx.update(|window, cx| {
            let filler = panel_handle(TabProbe::new(false, cx));
            let closable = TabProbe::new(true, cx);
            let activated = closable.read(cx).activated.clone();
            let closable = panel_handle(closable);
            let id = closable.panel_id(cx);
            let layout = DockLayout::tabs()
                .panel_view(filler, cx)
                .panel_view(closable, cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            (id, activated)
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        (area, skin, closable_id, activated, cx)
    }

    /// The height the first tab was drawn at. `Underline` tabs are taller than
    /// `Tab` tabs, so it tells which variant the bar was built with.
    fn first_tab_height(cx: &mut VisualTestContext) -> Pixels {
        cx.debug_bounds(format!("{TAB_SELECTOR}-0").leak())
            .expect("the bar draws its first tab")
            .size
            .height
    }

    #[gpui::test]
    fn tab_bars_use_the_tab_variant_by_default(cx: &mut TestAppContext) {
        let (_, skin, _, _, cx) = variant_bar(cx);
        assert_eq!(skin.shared().tab_variant(), TabVariant::Tab);
        let default = first_tab_height(cx);
        cx.update(|window, cx| {
            skin.set_tab_variant(TabVariant::Tab, cx);
            crate::test_redraw(window, cx);
        });
        assert_eq!(
            first_tab_height(cx),
            default,
            "choosing `Tab` explicitly draws what the default draws"
        );
    }

    #[gpui::test]
    fn the_tab_variant_updates_an_open_dock(cx: &mut TestAppContext) {
        let (_, skin, _, _, cx) = variant_bar(cx);
        let tab = first_tab_height(cx);
        for (variant, taller) in [(TabVariant::Underline, true), (TabVariant::Tab, false)] {
            cx.update(|_, cx| skin.set_tab_variant(variant, cx));
            cx.run_until_parked();
            cx.update(|window, cx| crate::test_redraw(window, cx));
            assert_eq!(skin.shared().tab_variant(), variant);
            assert_eq!(first_tab_height(cx) > tab, taller, "{variant:?}");
        }
    }

    /// Selecting a tab and closing one work whichever variant draws the bar.
    #[gpui::test]
    fn tabs_select_and_close_under_every_variant(cx: &mut TestAppContext) {
        for variant in [
            TabVariant::Tab,
            TabVariant::Outline,
            TabVariant::Pill,
            TabVariant::Segmented,
            TabVariant::Underline,
            TabVariant::Folder,
        ] {
            let (area, skin, closable_id, activated, cx) = variant_bar(cx);
            cx.update(|window, cx| {
                skin.set_tab_variant(variant, cx);
                crate::test_redraw(window, cx);
            });

            let tab = cx
                .debug_bounds(format!("{TAB_SELECTOR}-1").leak())
                .unwrap_or_else(|| panic!("{variant:?} draws the second tab"));
            cx.simulate_click(tab.center(), Modifiers::none());
            cx.run_until_parked();
            cx.update(|window, cx| crate::test_redraw(window, cx));
            assert!(activated.get(), "{variant:?}: clicking a tab selects it");

            let button = cx
                .debug_bounds(CLOSE_BUTTON_SELECTOR)
                .unwrap_or_else(|| panic!("{variant:?} draws the close button"));
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
            assert!(
                cx.update(|_, cx| area.read(cx).panel(closable_id).is_none()),
                "{variant:?}: the close button closes its tab"
            );
        }
    }

    /// Clicking a non-active tab's close button removes that panel by id and
    /// does not select it (`stop_propagation`). The displayed tab is a
    /// non-closable filler, so the only close button is the one under test.
    #[gpui::test]
    fn clicking_a_close_button_removes_only_that_tab(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let mut skin = None;
        let (area, cx) = cx.add_window_view(|window, cx| {
            let renderer = DockSkin::new(cx);
            skin = Some(renderer.clone());
            DockArea::new("skin", None, window, cx).with_renderer(renderer)
        });
        cx.update(|_, cx| skin.unwrap().set_close_button_visible(true, cx));

        let (closable_id, filler_id, activated) = cx.update(|window, cx| {
            let filler = TabProbe::new(false, cx);
            let closable = TabProbe::new(true, cx);
            let activated = closable.read(cx).activated.clone();
            let filler_handle = panel_handle(filler);
            let closable_handle = panel_handle(closable);
            let ids = (closable_handle.panel_id(cx), filler_handle.panel_id(cx));
            // Filler at ix 0 is the displayed tab; the closable tab at ix 1 is
            // never active, so its close button is the only one drawn.
            let layout = DockLayout::tabs()
                .panel_view(filler_handle, cx)
                .panel_view(closable_handle, cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            (ids.0, ids.1, activated)
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        assert!(
            cx.update(|_, cx| area.read(cx).panel(closable_id).is_some()),
            "the closable tab starts owned by the area"
        );

        let button = cx
            .debug_bounds(CLOSE_BUTTON_SELECTOR)
            .expect("the non-active closable tab draws a close button");
        cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        assert!(
            cx.update(|_, cx| area.read(cx).panel(closable_id).is_none()),
            "the close click removes exactly the tab it belongs to"
        );
        assert!(
            cx.update(|_, cx| area.read(cx).panel(filler_id).is_some()),
            "the displayed filler tab is untouched"
        );
        assert!(
            !activated.get(),
            "stop_propagation keeps the close click from also selecting the tab"
        );
    }

    #[gpui::test]
    fn middle_click_closes_an_inactive_tab_without_a_close_button(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(DockSkin::new(cx))
        });

        let (active_id, inactive_id, activated) = cx.update(|window, cx| {
            let active = panel_handle(TabProbe::new(false, cx));
            let inactive = TabProbe::new(true, cx);
            let activated = inactive.read(cx).activated.clone();
            let inactive = panel_handle(inactive);
            let ids = (active.panel_id(cx), inactive.panel_id(cx));
            let layout = DockLayout::tabs()
                .panel_view(active, cx)
                .panel_view(inactive, cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            (ids.0, ids.1, activated)
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(cx.debug_bounds(CLOSE_BUTTON_SELECTOR).is_none());

        let active = cx.debug_bounds("dock-tab-0").expect("active tab").center();
        let inactive = cx
            .debug_bounds("dock-tab-1")
            .expect("inactive tab")
            .center();
        for (position, button, panel_id) in [
            (active, MouseButton::Middle, active_id),
            (inactive, MouseButton::Right, inactive_id),
        ] {
            cx.simulate_mouse_down(position, button, Modifiers::none());
            cx.simulate_mouse_up(position, button, Modifiers::none());
            cx.run_until_parked();
            assert!(cx.read(|cx| area.read(cx).panel(panel_id).is_some()));
        }

        cx.simulate_mouse_down(inactive, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(inactive, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        cx.read(|cx| {
            let area = area.read(cx);
            assert!(area.panel(inactive_id).is_none());
            assert!(area.panel(active_id).is_some());
        });
        assert!(!activated.get(), "closing must not select the inactive tab");
    }

    #[gpui::test]
    fn middle_click_closes_active_tab_and_activates_remaining_tab(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(DockSkin::new(cx))
        });

        let (active_id, remaining_id, active_activated, remaining_activated) =
            cx.update(|window, cx| {
                let active = TabProbe::new(true, cx);
                let active_activated = active.read(cx).activated.clone();
                let active = panel_handle(active);
                let remaining = TabProbe::new(true, cx);
                let remaining_activated = remaining.read(cx).activated.clone();
                let remaining = panel_handle(remaining);
                let ids = (active.panel_id(cx), remaining.panel_id(cx));
                let layout = DockLayout::tabs()
                    .panel_view(active, cx)
                    .panel_view(remaining, cx);
                area.update(cx, |area, cx| area.set_center(layout, window, cx));
                (ids.0, ids.1, active_activated, remaining_activated)
            });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        assert!(active_activated.get(), "the first tab should be active");
        assert!(
            !remaining_activated.get(),
            "the remaining tab should be inactive"
        );

        let active = cx.debug_bounds("dock-tab-0").expect("active tab").center();
        cx.simulate_mouse_down(active, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(active, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();

        cx.read(|cx| {
            let area = area.read(cx);
            assert!(area.panel(active_id).is_none());
            assert!(area.panel(remaining_id).is_some());
        });
        assert!(
            remaining_activated.get(),
            "closing the active tab should activate the remaining tab"
        );
    }

    /// A click is left to the tab bar's animated reveal: the skin's own snap
    /// for a changed tab would land the strip on the first frame and cut the
    /// animation short.
    #[gpui::test]
    fn a_clicked_tab_is_revealed_by_the_tab_bar_not_snapped(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_reduce_motion(false);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(300.), px(300.)));
        cx.update(|window, cx| {
            let layout = (0..8).fold(DockLayout::tabs(), |layout, _| {
                layout.panel_view(panel_handle(Probe::new(cx)), cx)
            });
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        // `debug_bounds` takes a `'static` selector.
        let tab = |cx: &mut VisualTestContext, ix: usize| {
            cx.debug_bounds(format!("{TAB_SELECTOR}-{ix}").leak())
                .unwrap()
        };
        let first_left = |cx: &mut VisualTestContext| tab(cx, 0).left();
        let start = first_left(cx);
        // The tab that runs off the 300px window: only its first few pixels
        // show before the bar's toolbar.
        // The overflow menu button ends the strip.
        let strip_end = cx.debug_bounds("tab-bar-menu").unwrap().left();
        let clipped = (0..8)
            .map(|ix| tab(cx, ix))
            .find(|tab| tab.right() > strip_end)
            .unwrap();

        cx.simulate_click(
            clipped.origin + gpui::point(px(4.), px(16.)),
            Modifiers::none(),
        );
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert_eq!(first_left(cx), start, "the first frame has not snapped");

        let mut lefts = Vec::new();
        for _ in 0..60 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                crate::test_redraw(window, cx);
            });
            lefts.push(first_left(cx));
        }
        let end = *lefts.last().unwrap();
        assert!(end < start, "the strip scrolled");
        assert!(
            lefts.iter().any(|left| *left < start && *left > end),
            "the strip slid rather than jumped: {lefts:?}"
        );
    }

    /// The collapse button reports the user's toggle; a toggle made by code
    /// does not.
    #[gpui::test]
    fn the_collapse_button_reports_the_toggle(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("toggle", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update(|window, cx| {
            let center = DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx);
            let left = DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx);
            area.update(cx, |area, cx| {
                area.set_center(center, window, cx);
                area.set_dock(DockPlacement::Left, left, window, cx);
            });
            let events = events.clone();
            cx.subscribe(&area, move |_, event: &crate::dock::DockToggleEvent, _| {
                events
                    .borrow_mut()
                    .push((event.placement(), event.is_open()));
            })
            .detach();
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let selector = format!("{DOCK_TOGGLE_SELECTOR}-{:?}", DockPlacement::Left).leak();
        let button = cx
            .debug_bounds(selector)
            .expect("the left dock offers a toggle");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.read(|cx| area.read(cx).is_dock_open(DockPlacement::Left)));
        assert_eq!(*events.borrow(), vec![(DockPlacement::Left, false)]);

        cx.update(|window, cx| {
            area.update(cx, |area, cx| {
                area.toggle_dock(DockPlacement::Left, window, cx)
            });
        });
        cx.run_until_parked();
        assert_eq!(
            events.borrow().len(),
            1,
            "a toggle made by code is not reported"
        );
    }

    /// The buttons that collapse the side docks sit in the center's corner
    /// groups. When an app hides the panels there, the next group over takes
    /// the button, or the user could not collapse the dock any more.
    #[gpui::test]
    fn the_collapse_buttons_move_off_a_hidden_group(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("toggle", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(900.), px(600.)));
        let corners = cx.update(|window, cx| {
            let corners: [_; 2] =
                std::array::from_fn(|_| HideableProbe::new(Rc::new(Cell::new(px(0.))), cx));
            let center = DockLayout::h_split()
                .child(
                    DockLayout::tabs().panel_view(panel_handle(corners[0].clone()), cx),
                    Some(px(200.)),
                )
                .child(
                    DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx),
                    None,
                )
                .child(
                    DockLayout::tabs().panel_view(panel_handle(corners[1].clone()), cx),
                    Some(px(200.)),
                );
            let left = DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx);
            let right = DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx);
            area.update(cx, |area, cx| {
                area.set_center(center, window, cx);
                area.set_dock(DockPlacement::Left, left, window, cx);
                area.set_dock(DockPlacement::Right, right, window, cx);
            });
            corners
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        cx.update(|window, cx| {
            for corner in &corners {
                corner.update(cx, |corner, cx| corner.set_visible(false, cx));
            }
            window.refresh();
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        for placement in [DockPlacement::Left, DockPlacement::Right] {
            let button = cx
                .debug_bounds(format!("{DOCK_TOGGLE_SELECTOR}-{placement:?}").leak())
                .unwrap_or_else(|| panic!("no button collapses the {placement:?} dock"));
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
            assert!(!cx.read(|cx| area.read(cx).is_dock_open(placement)));
            cx.update(|window, cx| crate::test_redraw(window, cx));
        }
    }

    /// Clicking a tab on a collapsed bottom dock's strip opens the dock and
    /// reports it.
    #[gpui::test]
    fn opening_the_bottom_strip_reports_the_toggle(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("strip", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update(|window, cx| {
            // Two panels: a group with one panel draws its title, not a tab bar.
            let layout = DockLayout::tabs()
                .panel_view(panel_handle(Probe::new(cx)), cx)
                .panel_view(panel_handle(Probe::new(cx)), cx);
            area.update(cx, |area, cx| {
                area.set_dock(DockPlacement::Bottom, layout, window, cx);
                area.toggle_dock(DockPlacement::Bottom, window, cx);
            });
            let events = events.clone();
            cx.subscribe(&area, move |_, event: &crate::dock::DockToggleEvent, _| {
                events
                    .borrow_mut()
                    .push((event.placement(), event.is_open()));
            })
            .detach();
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(!cx.read(|cx| area.read(cx).is_dock_open(DockPlacement::Bottom)));

        let tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-0").leak())
            .expect("the collapsed strip still draws its tab");
        cx.simulate_click(tab.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*events.borrow(), vec![(DockPlacement::Bottom, true)]);
    }

    /// An 800×600 area whose bottom dock is closed, leaving its strip along
    /// the bottom edge. Returns the skin to change its settings.
    fn collapsed_bottom_dock(
        cx: &mut TestAppContext,
        layouts: impl FnOnce(&mut App) -> (Option<DockLayout>, DockLayout),
    ) -> (Entity<DockArea>, Rc<DockSkin>, &mut VisualTestContext) {
        cx.update(|cx| crate::init(cx));
        let mut skin = None;
        let (area, cx) = cx.add_window_view(|window, cx| {
            let renderer = DockSkin::new(cx);
            skin = Some(renderer.clone());
            DockArea::new("strip", None, window, cx).with_renderer(renderer)
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        cx.update(|window, cx| {
            let (center, bottom) = layouts(cx);
            area.update(cx, |area, cx| {
                if let Some(center) = center {
                    area.set_center(center, window, cx);
                }
                area.set_dock(DockPlacement::Bottom, bottom, window, cx);
                if area.is_dock_open(DockPlacement::Bottom) {
                    area.toggle_dock(DockPlacement::Bottom, window, cx);
                }
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        (area, skin.expect("the skin was built"), cx)
    }

    fn probes(count: usize, cx: &mut App) -> DockLayout {
        (0..count).fold(DockLayout::tabs(), |layout, _| {
            layout.panel_view(panel_handle(Probe::new(cx)), cx)
        })
    }

    fn drag(cx: &mut VisualTestContext, from: gpui::Point<Pixels>, to: gpui::Point<Pixels>) {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            from + gpui::point(px(20.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    /// The strip reopens the dock whether or not the skin draws the toggle
    /// button.
    #[gpui::test]
    fn a_collapsed_strip_opens_without_the_toggle_button(cx: &mut TestAppContext) {
        let (area, skin, cx) = collapsed_bottom_dock(cx, |cx| (None, probes(2, cx)));
        cx.update(|window, cx| {
            skin.set_toggle_button_visible(false, cx);
            crate::test_redraw(window, cx);
        });

        let tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-0").leak())
            .expect("the collapsed strip draws its tab");
        cx.simulate_click(tab.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.read(|cx| area.read(cx).is_dock_open(DockPlacement::Bottom)));
    }

    /// Every group of a split bottom dock is drawn as part of the strip, so
    /// each one reopens the dock, not only the group holding the toggle.
    #[gpui::test]
    fn every_group_on_a_collapsed_strip_opens_the_dock(cx: &mut TestAppContext) {
        let (area, _skin, cx) = collapsed_bottom_dock(cx, |cx| {
            let bottom = DockLayout::h_split()
                .child(probes(2, cx), None)
                .child(probes(3, cx), None);
            (None, bottom)
        });

        // Only the right group has a third tab.
        let tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-2").leak())
            .expect("the right group draws its tabs on the strip");
        cx.simulate_click(tab.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.read(|cx| area.read(cx).is_dock_open(DockPlacement::Bottom)));
    }

    /// A one-panel group draws a title row instead of tabs; on the strip the
    /// whole row reopens the dock, and its toggle button still opens it once.
    #[gpui::test]
    fn a_collapsed_title_row_opens_the_dock(cx: &mut TestAppContext) {
        let (area, skin, cx) = collapsed_bottom_dock(cx, |cx| (None, probes(1, cx)));
        cx.update(|window, cx| {
            skin.set_toggle_button_visible(false, cx);
            crate::test_redraw(window, cx);
        });

        let row = cx
            .debug_bounds(TITLE_SELECTOR)
            .expect("the collapsed strip draws the title row");
        cx.simulate_click(row.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.read(|cx| area.read(cx).is_dock_open(DockPlacement::Bottom)));

        cx.update(|window, cx| {
            area.update(cx, |area, cx| {
                area.toggle_dock(DockPlacement::Bottom, window, cx)
            });
            skin.set_toggle_button_visible(true, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        let button = cx
            .debug_bounds(format!("{DOCK_TOGGLE_SELECTOR}-{:?}", DockPlacement::Bottom).leak())
            .expect("the title row offers the toggle");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.read(|cx| area.read(cx).is_dock_open(DockPlacement::Bottom)),
            "the button and the row must not both toggle the dock"
        );
    }

    /// A center whose two groups draw title rows, over a closed bottom dock
    /// of two one-panel groups, so every title row would be draggable if the
    /// strip allowed it. Returns the center's left panel and the bottom's
    /// right one.
    fn title_rows_over_a_collapsed_strip(
        cx: &mut TestAppContext,
    ) -> (Entity<DockArea>, PanelId, PanelId, &mut VisualTestContext) {
        let mut ids = None;
        let (area, _skin, cx) = collapsed_bottom_dock(cx, |cx| {
            let center_left = panel_handle(Probe::new(cx));
            let bottom_right = panel_handle(Probe::new(cx));
            ids = Some((center_left.panel_id(cx), bottom_right.panel_id(cx)));
            let center = DockLayout::h_split()
                .child(DockLayout::tabs().panel_view(center_left, cx), None)
                .child(probes(1, cx), None);
            let bottom = DockLayout::h_split()
                .child(probes(1, cx), None)
                .child(DockLayout::tabs().panel_view(bottom_right, cx), None);
            (Some(center), bottom)
        });
        let (center_left, bottom_right) = ids.expect("the panels were made");
        (area, center_left, bottom_right, cx)
    }

    fn holds(
        area: &Entity<DockArea>,
        placement: DockPlacement,
        panel: PanelId,
        cx: &mut VisualTestContext,
    ) -> bool {
        cx.read(|cx| {
            area.read(cx)
                .layout(placement)
                .and_then(|tree| tree.find_panel_node(panel))
                .is_some()
        })
    }

    // The strip runs along the bottom 29px of the 600px window; the center's
    // title rows are the top 30px. Each half is 400px wide.

    /// A panel dropped on a collapsed title row would vanish into the closed
    /// dock, so the row takes no drop, as the strip's tabs do not.
    #[gpui::test]
    fn a_collapsed_title_row_takes_no_drop(cx: &mut TestAppContext) {
        let (area, center_left, _, cx) = title_rows_over_a_collapsed_strip(cx);
        drag(
            cx,
            gpui::point(px(40.), px(15.)),
            gpui::point(px(460.), px(585.)),
        );
        assert!(holds(&area, DockPlacement::Center, center_left, cx));
    }

    /// A collapsed title row starts no drag, as the strip's tabs do not.
    #[gpui::test]
    fn a_collapsed_title_row_starts_no_drag(cx: &mut TestAppContext) {
        let (area, _, bottom_right, cx) = title_rows_over_a_collapsed_strip(cx);
        drag(
            cx,
            gpui::point(px(440.), px(585.)),
            gpui::point(px(460.), px(15.)),
        );
        assert!(holds(&area, DockPlacement::Bottom, bottom_right, cx));
    }

    /// A dock that refuses to close is not reported as toggled.
    #[gpui::test]
    fn a_refused_toggle_is_not_reported(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("refuse", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update(|window, cx| {
            let layout = DockLayout::tabs().panel_view(panel_handle(Probe::new(cx)), cx);
            area.update(cx, |area, cx| {
                area.set_dock(DockPlacement::Left, layout, window, cx);
                area.set_dock_collapsible(DockPlacement::Left, false, window, cx);
            });
            let events = events.clone();
            cx.subscribe(&area, move |_, event: &crate::dock::DockToggleEvent, _| {
                events
                    .borrow_mut()
                    .push((event.placement(), event.is_open()));
            })
            .detach();
        });
        cx.update(|window, cx| {
            area.update(cx, |area, cx| {
                toggle_dock_by_user(area, DockPlacement::Left, window, cx)
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| area.read(cx).is_dock_open(DockPlacement::Left)));
        assert!(events.borrow().is_empty());
    }

    /// A collapsed group offers no close button, though the same group does
    /// while open. Before/after collapse isolates `!collapsed`; nothing else
    /// changes.
    #[gpui::test]
    fn a_collapsed_group_draws_no_close_button_and_ignores_middle_click(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let mut skin = None;
        let (area, cx) = cx.add_window_view(|window, cx| {
            let renderer = DockSkin::new(cx);
            skin = Some(renderer.clone());
            DockArea::new("skin", None, window, cx).with_renderer(renderer)
        });
        cx.update(|_, cx| skin.unwrap().set_close_button_visible(true, cx));
        // Two closable panels so the group is draggable (not on its last
        // visible panel) and offers close buttons while open.
        let panel_id = cx.update(|window, cx| {
            let a = panel_handle(TabProbe::new(true, cx));
            let b = panel_handle(TabProbe::new(true, cx));
            let panel_id = a.panel_id(cx);
            let layout = DockLayout::tabs().panel_view(a, cx).panel_view(b, cx);
            area.update(cx, |area, cx| {
                area.set_dock(DockPlacement::Bottom, layout, window, cx);
                if !area.is_dock_open(DockPlacement::Bottom) {
                    area.toggle_dock(DockPlacement::Bottom, window, cx);
                }
            });
            panel_id
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(
            cx.debug_bounds(CLOSE_BUTTON_SELECTOR).is_some(),
            "an open group with two closable panels offers a close button"
        );

        // Collapse the bottom dock: its strip stays clickable, but the close
        // buttons on it must not.
        cx.update(|window, cx| {
            area.update(cx, |area, cx| {
                area.toggle_dock(DockPlacement::Bottom, window, cx)
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(
            cx.debug_bounds(CLOSE_BUTTON_SELECTOR).is_none(),
            "a collapsed group must not offer a close button"
        );

        let tab = cx
            .debug_bounds("dock-tab-0")
            .expect("collapsed tab")
            .center();
        cx.simulate_mouse_down(tab, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(tab, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        cx.read(|cx| {
            let area = area.read(cx);
            assert!(area.panel(panel_id).is_some());
            assert!(!area.is_dock_open(DockPlacement::Bottom));
        });
    }

    /// #4197: a group showing one panel draws a title row instead of a tab
    /// strip, and that row has to take a dropped tab like the strip does.
    #[gpui::test]
    fn a_tab_dropped_on_a_one_panel_title_row_joins_that_group(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));

        let (left, right) = cx.update(|window, cx| {
            let left = panel_handle(Probe::new(cx));
            let right = panel_handle(Probe::new(cx));
            let ids = (left.panel_id(cx), right.panel_id(cx));
            let layout = DockLayout::h_split()
                .child(DockLayout::tabs().panel_view(left, cx), None)
                .child(DockLayout::tabs().panel_view(right, cx), None);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            ids
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let group_of = |cx: &mut VisualTestContext, panel| {
            cx.update(|_, cx| {
                area.read(cx)
                    .layout(DockPlacement::Center)
                    .and_then(|tree| tree.find_panel_node(panel))
            })
        };
        assert_ne!(group_of(cx, left), group_of(cx, right));

        // Each half is 400px wide; the title rows are the top 30px. Grab the
        // left title near its start and release on the right title, clear of
        // its toolbar.
        let from = gpui::point(px(40.), px(15.));
        let to = gpui::point(px(460.), px(15.));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            gpui::point(px(60.), px(15.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        assert_eq!(
            group_of(cx, left),
            group_of(cx, right),
            "the dragged panel joins the group whose title row it was dropped on"
        );
    }

    #[gpui::test]
    fn a_tab_dropped_on_the_empty_part_of_a_tab_strip_joins_that_group(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));

        let (left, right) = cx.update(|window, cx| {
            let left = panel_handle(Probe::new(cx));
            let left_2 = panel_handle(Probe::new(cx));
            let right = panel_handle(Probe::new(cx));
            let ids = (left.panel_id(cx), right.panel_id(cx));
            let layout = DockLayout::h_split()
                .child(
                    DockLayout::tabs()
                        .panel_view(left, cx)
                        .panel_view(left_2, cx),
                    None,
                )
                .child(DockLayout::tabs().panel_view(right, cx), None);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            ids
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let group_of = |cx: &mut VisualTestContext, panel| {
            cx.update(|_, cx| {
                area.read(cx)
                    .layout(DockPlacement::Center)
                    .and_then(|tree| tree.find_panel_node(panel))
            })
        };
        assert_ne!(group_of(cx, left), group_of(cx, right));

        // Grab the right group's one-panel title and release on the left
        // strip past its two tabs, clear of its toolbar.
        let from = gpui::point(px(440.), px(15.));
        let to = gpui::point(px(300.), px(15.));
        let last_tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-1").leak())
            .expect("the left strip draws its second tab");
        let suffix = cx
            .debug_bounds(TAB_BAR_SUFFIX_SELECTOR)
            .expect("the left strip draws its suffix");
        assert!(last_tab.right() < to.x && to.x < suffix.left());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            gpui::point(px(420.), px(15.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        assert_eq!(
            group_of(cx, left),
            group_of(cx, right),
            "the dragged panel joins the group whose empty strip it was dropped on"
        );
        let active = cx.update(|_, cx| {
            let area = area.read(cx);
            let tree = area.layout(DockPlacement::Center)?;
            match tree.find_node(tree.find_panel_node(right)?)?.kind() {
                PaneRef::Tabs { panels, active_ix } => panels.get(active_ix).copied(),
                PaneRef::Split { .. } => None,
            }
        });
        assert_eq!(
            active,
            Some(right),
            "a panel dropped on the empty strip becomes the active tab"
        );
    }

    /// Selecting a tab reveals it, whatever direction the strip runs.
    ///
    /// `ScrollHandle` indexes the strip's children in layout order. A
    /// right-to-left bar reverses its tabs and lays the trailing space out
    /// before them, so tab `ix` is not child `ix`; asking for `ix` scrolls to
    /// some other tab and leaves the selected one off screen.
    #[gpui::test]
    fn selecting_a_tab_reveals_it_in_a_right_to_left_strip(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("rtl-reveal", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(300.), px(300.)));

        let last = cx.update(|window, cx| {
            let mut layout = DockLayout::tabs();
            let mut last = None;
            for _ in 0..8 {
                let panel = panel_handle(Probe::new(cx));
                last = Some(panel.panel_id(cx));
                layout = layout.panel_view(panel, cx);
            }
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            last.expect("eight panels")
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        // Selecting it without a click: the tab bar's own reveal only runs for
        // clicks, so the group's skin is what has to bring it into view.
        cx.update(|window, cx| {
            area.update(cx, |area, cx| area.select_panel(last, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-7").leak())
            .expect("the selected tab is drawn");
        let width = cx.update(|window, _| window.viewport_size().width);
        assert!(
            tab.left() >= px(0.),
            "the selected tab starts off screen: {tab:?} in a {width:?} bar"
        );
        assert!(
            tab.right() <= width,
            "the selected tab runs past the bar: {tab:?} in a {width:?} bar"
        );
    }

    struct WideProbe {
        focus_handle: FocusHandle,
        title: &'static str,
    }

    impl WideProbe {
        fn new(title: &'static str, cx: &mut App) -> Entity<Self> {
            cx.new(|cx| Self {
                focus_handle: cx.focus_handle(),
                title,
            })
        }
    }

    impl gpui_base::dock::Panel for WideProbe {
        fn panel_name(&self) -> &'static str {
            "WideProbe"
        }
    }

    impl Panel for WideProbe {
        fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.title
        }
    }

    impl EventEmitter<PanelEvent> for WideProbe {}

    impl Focusable for WideProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for WideProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    #[gpui::test]
    fn selecting_a_wide_tab_in_a_right_to_left_strip_shows_its_start_edge(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("rtl-wide-reveal", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(300.), px(300.)));

        let wide = cx.update(|window, cx| {
            let wide = panel_handle(WideProbe::new(
                "A dock tab title that is much wider than the whole strip",
                cx,
            ));
            let short = panel_handle(Probe::new(cx));
            let wide_id = wide.panel_id(cx);
            let layout = DockLayout::tabs()
                .panel_view(short, cx)
                .panel_view(wide, cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            wide_id
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        // The right-to-left strip starts at its first tab, so the first
        // tab's right edge is the strip's right edge.
        let start_right = cx
            .debug_bounds(format!("{TAB_SELECTOR}-0").leak())
            .expect("the first tab is drawn")
            .right();

        cx.update(|window, cx| {
            area.update(cx, |area, cx| area.select_panel(wide, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-1").leak())
            .expect("the selected tab is drawn");
        assert!(
            tab.size.width > px(300.),
            "the tab must be wider than the strip: {tab:?}"
        );
        assert_eq!(
            tab.right(),
            start_right,
            "a wide tab is revealed from its start edge: {tab:?}"
        );
    }

    /// The same edge, when the wide tab is already the active one before the
    /// strip has ever been laid out: the correction waits for the bounds
    /// rather than revealing from the wrong edge on the only frame there is.
    #[gpui::test]
    fn a_wide_active_tab_is_revealed_from_its_start_edge_on_the_first_layout(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            crate::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("rtl-wide-first", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(300.), px(300.)));

        cx.update(|window, cx| {
            let wide = panel_handle(WideProbe::new(
                "A dock tab title that is much wider than the whole strip",
                cx,
            ));
            let short = panel_handle(Probe::new(cx));
            let wide_id = wide.panel_id(cx);
            let layout = DockLayout::tabs()
                .panel_view(short, cx)
                .panel_view(wide, cx);
            area.update(cx, |area, cx| {
                area.set_center(layout, window, cx);
                area.select_panel(wide_id, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        // The overflow menu button appears once the strip is measured; the
        // next frame keeps the tabs in place under the narrower strip.
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            crate::test_redraw(window, cx);
        });

        let tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-1").leak())
            .expect("the selected tab is drawn");
        let width = cx.update(|window, _| window.viewport_size().width);
        assert!(
            tab.size.width > width,
            "the tab must be wider than the strip: {tab:?}"
        );
        assert_eq!(
            tab.right(),
            width,
            "a wide tab is revealed from its start edge: {tab:?}"
        );
    }

    #[gpui::test]
    fn a_pending_reveal_survives_tabs_being_hidden_before_it_is_placed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
        });
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("rtl-reveal-hidden", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(300.), px(300.)));

        cx.update(|window, cx| {
            let first = HideableProbe::new(Rc::new(Cell::new(px(0.))), cx);
            let second = HideableProbe::new(Rc::new(Cell::new(px(0.))), cx);
            let wide = panel_handle(WideProbe::new(
                "A dock tab title that is much wider than the whole strip",
                cx,
            ));
            let wide_id = wide.panel_id(cx);
            let layout = DockLayout::tabs()
                .panel_view(panel_handle(first.clone()), cx)
                .panel_view(panel_handle(second.clone()), cx)
                .panel_view(wide, cx);
            area.update(cx, |area, cx| {
                area.set_center(layout, window, cx);
                area.select_panel(wide_id, window, cx);
            });
            // The strip has no bounds yet, so this frame only records the
            // reveal; it is placed on a later frame.
            crate::test_redraw(window, cx);
            // A tab before it is hidden before the reveal is placed. The
            // request must follow the panel, not the position it had.
            first.update(cx, |probe, cx| probe.set_visible(false, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        // The overflow menu button appears once the strip is measured; the
        // next frame keeps the tabs in place under the narrower strip.
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            crate::test_redraw(window, cx);
        });

        let tab = cx
            .debug_bounds(format!("{TAB_SELECTOR}-2").leak())
            .expect("the selected tab is drawn");
        let width = cx.update(|window, _| window.viewport_size().width);
        assert!(
            tab.size.width > width,
            "the tab must be wider than the strip: {tab:?}"
        );
        assert_eq!(
            tab.right(),
            width,
            "the selected tab, not another, is revealed from its start edge: {tab:?}"
        );
    }

    /// A panel that gives a plain name for its tab.
    struct NamedProbe {
        focus_handle: FocusHandle,
    }

    impl gpui_base::dock::Panel for NamedProbe {
        fn panel_name(&self) -> &'static str {
            "NamedProbe"
        }
    }

    impl Panel for NamedProbe {
        fn tab_name(&self, _: &App) -> Option<SharedString> {
            Some("A tab name".into())
        }
    }

    impl EventEmitter<PanelEvent> for NamedProbe {}

    impl Focusable for NamedProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for NamedProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// A panel whose title is an element that a test can find.
    struct TitledProbe {
        focus_handle: FocusHandle,
    }

    impl gpui_base::dock::Panel for TitledProbe {
        fn panel_name(&self) -> &'static str {
            "TitledProbe"
        }
    }

    impl Panel for TitledProbe {
        fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .debug_selector(|| "title-element".into())
                .child("A title")
        }
    }

    impl EventEmitter<PanelEvent> for TitledProbe {}

    impl Focusable for TitledProbe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for TitledProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// Every row of the overflow menu shows its tab's title, whether the panel
    /// gives a plain `tab_name` or only a title element.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn the_overflow_menu_shows_the_tab_titles(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(240.), px(400.)));
        cx.update(|window, cx| {
            let named = cx.new(|cx| NamedProbe {
                focus_handle: cx.focus_handle(),
            });
            let layout = (0..6).fold(
                DockLayout::tabs().panel_view(panel_handle(named), cx),
                |layout, _| {
                    let titled = cx.new(|cx| TitledProbe {
                        focus_handle: cx.focus_handle(),
                    });
                    layout.panel_view(panel_handle(titled), cx)
                },
            );
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        });
        // The menu button appears once the strip is measured.
        for _ in 0..3 {
            cx.update(|window, cx| {
                crate::test_redraw(window, cx);
                window.simulate_next_frame(cx);
            });
            cx.run_until_parked();
        }

        let first = |role: gpui::Role, cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                gpui_base::test_support::find_all(window, &[], &gpui::ElementId::from(0usize))
                    .into_iter()
                    .find(|item| item.role() == Some(role))
                    .and_then(|item| item.label().map(str::to_string))
            })
        };
        assert_eq!(first(gpui::Role::Tab, cx).as_deref(), Some("A tab name"));

        let button = cx
            .debug_bounds("tab-bar-menu")
            .expect("the strip overflows, so its menu button shows");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.update(|window, cx| crate::test_redraw(window, cx));

        assert_eq!(
            first(gpui::Role::MenuItem, cx).as_deref(),
            Some("A tab name")
        );
        // The selector holds the last element painted under it, and the menu is
        // painted after the strip.
        let title = cx
            .debug_bounds("title-element")
            .expect("the title element is drawn");
        assert!(
            title.top() > button.bottom(),
            "a panel with only a title element draws it in its row: {title:?}"
        );
    }

    /// The drag preview is as wide as its title needs, up to its maximum.
    #[gpui::test]
    fn the_drag_preview_fits_its_title(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (area, cx) = cx.add_window_view(|window, cx| {
            DockArea::new("skin", None, window, cx).with_renderer(DockSkin::new(cx))
        });
        cx.simulate_resize(gpui::size(px(1200.), px(600.)));

        let mut width_of = |title: &'static str| {
            cx.update(|window, cx| {
                let layout = DockLayout::tabs()
                    .panel_view(panel_handle(WideProbe::new(title, cx)), cx)
                    .panel_view(panel_handle(Probe::new(cx)), cx);
                area.update(cx, |area, cx| area.set_center(layout, window, cx));
            });
            cx.run_until_parked();
            cx.update(|window, cx| crate::test_redraw(window, cx));
            let from = gpui::point(px(20.), px(15.));
            let to = gpui::point(px(200.), px(200.));
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            cx.update(|window, cx| crate::test_redraw(window, cx));
            let preview = cx
                .debug_bounds(DRAG_PREVIEW_SELECTOR)
                .expect("a dragged tab draws its preview");
            cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            preview.size.width
        };

        let short = width_of("Todo");
        let long = width_of("Quarterly budget overview");
        let endless = width_of(
            "A title that is far longer than any drag preview should ever be allowed to grow",
        );
        assert!(short < long, "{short} {long}");
        assert!(long < endless, "{long} {endless}");
        assert_eq!(endless, px(256.));
    }

    /// Base takes the drop placeholder's starting rectangle from the preview,
    /// so the preview reports the size it is drawn at.
    #[gpui::test]
    fn the_drag_preview_reports_its_drawn_size(cx: &mut TestAppContext) {
        struct Host(Entity<DragPanelPreview>);

        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                h_flex().items_start().child(self.0.clone())
            }
        }

        let (area, _, cx) = recording_area(cx);
        let (panel, drag) = cx.update(|window, cx| {
            let panel = panel_handle(WideProbe::new("Quarterly budget overview", cx));
            let id = panel.panel_id(cx);
            let layout = DockLayout::tabs().panel_view(panel.clone(), cx);
            let node = area.update(cx, |area, cx| {
                area.set_center(layout, window, cx);
                area.layout(DockPlacement::Center)
                    .and_then(|tree| tree.find_panel_node(id))
                    .expect("the panel is in the center")
            });
            (panel, DragPanel::new(id, node))
        });

        let (_, cx) = cx.add_window_view(|_, cx| {
            let drag = drag.clone();
            Host(cx.new(|_| DragPanelPreview { panel, drag }))
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        let drawn = cx
            .debug_bounds(DRAG_PREVIEW_SELECTOR)
            .expect("the preview is drawn");
        assert_eq!(drag.preview_size(), drawn.size);
    }
}
