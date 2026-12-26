use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui::{
    Anchor, AnyElement, App, AppContext as _, Background, Bounds, BoxShadow, ClickEvent, Context,
    Edges, Element, ElementId, Entity, EntityId, GlobalElementId, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Position, Rems, Render,
    RenderOnce, ScrollHandle, SharedString, StatefulInteractiveElement as _, Style,
    StyleRefinement, Styled, Window, canvas, div, point, prelude::FluentBuilder as _, px, rems,
};
use gpui_base::{LayoutDirection, LogicalStyledExt as _, spring};
use rust_i18n::t;
use smallvec::SmallVec;

use super::{
    Tab, TabVariant,
    tab::{DRAG_PREVIEW_MAX_WIDTH, FOLDER_TAB_GAP, FolderTabMetrics, TabMenuTitle, tab_text_size},
};
use crate::button::{Button, ButtonVariants as _};
use crate::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use crate::scroll::ScrollableMask;
use crate::{
    ActiveTheme, ElementExt, Icon, InteractiveElementExt as _, Selectable, Sizable, Size,
    StyledExt, h_flex,
    styled::{DISABLED_OPACITY, raised_shadow},
};

struct TabIndicatorBounds {
    container: Bounds<Pixels>,
    tabs: Vec<Bounds<Pixels>>,
    /// Where the last render placed the indicator, as [`Self::place`] gives it
    /// (no width before the tabs were measured).
    placed: (Pixels, Pixels),
    /// The direction the tabs were laid out in.
    rtl: bool,
}

impl TabIndicatorBounds {
    fn new(num_tabs: usize, rtl: bool) -> Self {
        Self {
            container: Bounds::default(),
            tabs: vec![Bounds::default(); num_tabs],
            placed: (px(0.), px(0.)),
            rtl,
        }
    }

    fn resize(&mut self, num_tabs: usize, rtl: bool) {
        // The other direction places every tab elsewhere, so the indicator
        // starts anew once they are measured, as on the bar's first frame.
        if self.rtl != rtl {
            self.rtl = rtl;
            self.tabs.clear();
        }
        self.tabs.resize(num_tabs, Bounds::default());
    }

    /// Where the tab at `ix` is: its left edge from the start edge of the
    /// first tab, and its width. The start edge stays in place when tabs are
    /// added or removed at the end.
    fn place(&self, ix: usize) -> Option<(Pixels, Pixels)> {
        let first = self.tabs.first()?;
        let start = if self.rtl {
            first.right()
        } else {
            first.left()
        };
        let tab = self.tabs.get(ix)?;
        Some((tab.left() - start, tab.size.width))
    }
}

/// The parts that place the indicator of a right-to-left bar.
///
/// The indicator is painted behind every tab, so it is a child of the tab laid
/// out first. In a right-to-left bar that is the last tab, which moves away
/// from the others as tabs are added, while the indicator is placed from the
/// first tab. Its layout is known by the time the indicator is prepainted, so
/// the two never disagree for a frame.
struct RtlIndicatorPart {
    first_tab: Rc<Cell<Option<LayoutId>>>,
    /// The indicator and its left edge from the start edge of the first tab,
    /// or nothing for the part that fills the first tab.
    indicator: Option<(AnyElement, Pixels)>,
}

impl Element for RtlIndicatorPart {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(px(0.).into()),
            ..Style::default()
        };
        let indicator = self
            .indicator
            .as_mut()
            .map(|(indicator, _)| indicator.request_layout(window, cx));
        let layout_id = window.request_layout(style, indicator, cx);
        if self.indicator.is_none() {
            self.first_tab.set(Some(layout_id));
        }
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(((indicator, left), first_tab)) =
            self.indicator.as_mut().zip(self.first_tab.get())
        {
            let left = window.layout_bounds(first_tab).right() + *left;
            window.with_element_offset(point(left - bounds.left(), px(0.)), |window| {
                indicator.prepaint(window, cx);
            });
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some((indicator, _)) = &mut self.indicator {
            indicator.paint(window, cx);
        }
    }
}

/// Builds a tab's context menu, given the tab's index.
type TabContextMenu = dyn Fn(usize, PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu;

/// A TabBar element that contains multiple [`Tab`] items.
#[derive(IntoElement)]
pub struct TabBar {
    id: ElementId,
    base: gpui_base::Tabs,
    style: StyleRefinement,
    scroll_handle: Option<ScrollHandle>,
    prefix: Option<AnyElement>,
    suffix: Option<AnyElement>,
    children: SmallVec<[Tab; 2]>,
    last_empty_space: AnyElement,
    selected_index: Option<usize>,
    variant: TabVariant,
    size: Size,
    menu: bool,
    menu_when_overflowing: bool,
    max_width: Option<Pixels>,
    on_click: Option<Rc<dyn Fn(&usize, &mut Window, &mut App) + 'static>>,
    context_menu: Option<Rc<TabContextMenu>>,
    on_reorder: Option<Rc<dyn Fn(usize, usize, &mut Window, &mut App) + 'static>>,
}

impl TabBar {
    /// Create a new TabBar.
    pub fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
            base: gpui_base::Tabs::new(id).px(px(-1.)),
            style: StyleRefinement::default(),
            children: SmallVec::new(),
            scroll_handle: None,
            prefix: None,
            suffix: None,
            variant: TabVariant::default(),
            size: Size::default(),
            last_empty_space: div().w_3().into_any_element(),
            selected_index: None,
            on_click: None,
            context_menu: None,
            menu: false,
            menu_when_overflowing: false,
            max_width: None,
            on_reorder: None,
        }
    }

    /// Set the Tab variant, all children will inherit the variant.
    pub fn with_variant(mut self, variant: TabVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Set the Tab variant to Pill, all children will inherit the variant.
    pub fn pill(mut self) -> Self {
        self.variant = TabVariant::Pill;
        self
    }

    /// Set the Tab variant to Outline, all children will inherit the variant.
    pub fn outline(mut self) -> Self {
        self.variant = TabVariant::Outline;
        self
    }

    /// Set the Tab variant to Segmented, all children will inherit the variant.
    pub fn segmented(mut self) -> Self {
        self.variant = TabVariant::Segmented;
        self
    }

    /// Set the Tab variant to Underline, all children will inherit the variant.
    pub fn underline(mut self) -> Self {
        self.variant = TabVariant::Underline;
        self
    }

    /// Set the Tab variant to Folder, all children will inherit the variant.
    pub fn folder(mut self) -> Self {
        self.variant = TabVariant::Folder;
        self
    }

    /// Set whether to show the menu button when tabs overflow, default is false.
    pub fn menu(mut self, menu: bool) -> Self {
        self.menu = menu;
        self
    }

    /// Show the menu button only while the tabs do not fit in the bar. The
    /// dock uses this so tab groups that fit look as before.
    pub(crate) fn menu_when_overflowing(mut self) -> Self {
        self.menu_when_overflowing = true;
        self
    }

    /// Set the maximum width of each tab. Labels longer than this width are
    /// truncated with an ellipsis. Does not apply to icon-only tabs. The
    /// overflow menu still shows the full label.
    pub fn max_width(mut self, width: impl Into<Pixels>) -> Self {
        self.max_width = Some(width.into());
        self
    }

    /// Track the scroll of the TabBar.
    ///
    /// Clicking a tab scrolls it into view along with part of the next tab,
    /// but changing the selection, the tabs or the layout does not. Use the
    /// tracked [`ScrollHandle`] to request an explicit reveal when needed.
    pub fn track_scroll(mut self, scroll_handle: &ScrollHandle) -> Self {
        self.scroll_handle = Some(scroll_handle.clone());
        self
    }

    /// Set the prefix element of the TabBar
    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.prefix = Some(prefix.into_any_element());
        self
    }

    /// Set the suffix element of the TabBar
    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.suffix = Some(suffix.into_any_element());
        self
    }

    /// Add children of the TabBar, all children will inherit the variant.
    pub fn children(mut self, children: impl IntoIterator<Item = impl Into<Tab>>) -> Self {
        self.children.extend(children.into_iter().map(Into::into));
        self
    }

    /// Add child of the TabBar, tab will inherit the variant.
    pub fn child(mut self, child: impl Into<Tab>) -> Self {
        self.children.push(child.into());
        self
    }

    /// Set the selected index of the TabBar.
    pub fn selected_index(mut self, index: usize) -> Self {
        self.selected_index = Some(index);
        self
    }

    /// Set the last empty space element of the TabBar.
    pub fn last_empty_space(mut self, last_empty_space: impl IntoElement) -> Self {
        self.last_empty_space = last_empty_space.into_any_element();
        self
    }

    /// Set the on_click callback of the TabBar, the first parameter is the index of the clicked tab.
    ///
    /// When this is set, the children's on_click will be ignored.
    pub fn on_click<F>(mut self, on_click: F) -> Self
    where
        F: Fn(&usize, &mut Window, &mut App) + 'static,
    {
        self.on_click = Some(Rc::new(on_click));
        self
    }

    /// Set a context menu for the tabs, shown when one is right-clicked (or
    /// long-pressed); the builder receives the index of that tab, so its
    /// items (Close, Close Others, Close to the Right, ...) act on it.
    ///
    /// A [`Tab`] handed to the bar cannot carry a menu of its own, as the bar
    /// takes each child as a `Tab`; this is the per-tab menu editors and
    /// browsers put on their tabs.
    pub fn context_menu<F>(mut self, f: F) -> Self
    where
        F: Fn(usize, PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    {
        self.context_menu = Some(Rc::new(f));
        self
    }

    /// Let the user rearrange the tabs by dragging one onto another, the way
    /// browser tabs reorder. The callback's presence turns reordering on, the
    /// way SwiftUI's `.onMove` gates list moves; there is no separate flag.
    /// The bar itself stays stateless: on the drop it calls back with the
    /// dragged tab's index and the index that tab should occupy once the move
    /// has removed it from its old position, and the caller applies the
    /// order. The drop lands on the side of the target the pointer is on, so
    /// dragging onto the last tab's far half reaches the end of the bar.
    /// Disabled tabs never start a drag. The drag ghost and the drop-side
    /// insertion line come with the callback and cannot be turned off
    /// separately.
    pub fn on_reorder<F>(mut self, on_reorder: F) -> Self
    where
        F: Fn(usize, usize, &mut Window, &mut App) + 'static,
    {
        self.on_reorder = Some(Rc::new(on_reorder));
        self
    }

    /// Where a drop on target `ix` should place a tab coming from `from`:
    /// the index the moved tab occupies once the move removes it. `after`
    /// picks the side of the target the pointer is on: `false` lands on its
    /// index, `true` lands past it, which keeps the end of the bar reachable.
    fn reorder_to(from: usize, ix: usize, after: bool) -> usize {
        let target = ix + usize::from(after);
        if target > from { target - 1 } else { target }
    }

    /// Whether a drop at `x` lands past the target: the half of the target's
    /// bounds the pointer is on, mirrored in a right-to-left strip where the
    /// left half is the past side.
    fn drops_after(x: Pixels, bounds: Bounds<Pixels>, rtl: bool) -> bool {
        (x - bounds.center().x > px(0.)) != rtl
    }

    /// Attach the drag listeners that reorder a bar tab to the tab itself:
    /// the base tab stops a left-button press from reaching a parent element
    /// (tabs.rs:196), so listeners on a wrapping element would never see the
    /// press that starts the drag. The drag carries its tab's index, and a
    /// drop on the tab at `ix` reports
    /// `(dragged, reorder_to(dragged, ix, after))` to [`Self::on_reorder`],
    /// where `after` is the side of the tab the pointer dropped on.
    fn attach_drag_reorder(
        on_reorder: Rc<dyn Fn(usize, usize, &mut Window, &mut App) + 'static>,
        drop_after: Entity<bool>,
        rtl: bool,
        ix: usize,
        label: Option<SharedString>,
        tab: Tab,
        cx: &App,
    ) -> Tab {
        let after = *drop_after.read(cx);
        let drop_color: gpui::Fill = cx.theme().drag_border.into();
        let move_side = drop_after.clone();
        let group: SharedString = format!("tab-bar-drop-{ix}").into();
        let bar = drop_after.entity_id();
        let size = tab.size;

        tab.on_drag(TabBarDrag { bar, from: ix }, move |_, _, _, cx| {
            let label = label.clone();
            cx.new(|_| TabBarDragPreview { label, size })
        })
        // Every tab hears every move of an active drag, so only the one
        // under the pointer records which half the drop lands on, and only
        // a change of half redraws the bar.
        .on_drag_move::<TabBarDrag>(move |event, _, cx| {
            if event.drag(cx).bar == bar && event.bounds.contains(&event.event.position) {
                let after = Self::drops_after(event.event.position.x, event.bounds, rtl);
                move_side.update(cx, |side, cx| {
                    if *side != after {
                        *side = after;
                        cx.notify();
                    }
                });
            }
        })
        // An insertion line on the resolved edge, as the dock marks its
        // tab-strip drops: the start edge lands on the target's index, the
        // end edge past it, mirrored in a right-to-left strip. It is an
        // absolutely positioned overlay, so the tab's own borders and width
        // stay unchanged while it is shown.
        .drop_line(
            // The group is of this overlay, as big as the tab: one on the tab
            // itself would replace the caller's.
            div().absolute().inset_0().group(group.clone()).child(
                div()
                    // GPUI applies a group's drag style only to an element with a
                    // hitbox, which this style of its own gives the line.
                    .drag_over::<TabBarDrag>(|style, _, _, _| style)
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .map(|this| {
                        if after != rtl {
                            this.right_0()
                        } else {
                            this.left_0()
                        }
                    })
                    .can_drop(move |drag, _, _| {
                        drag.downcast_ref::<TabBarDrag>()
                            .is_some_and(|drag| drag.bar == bar)
                    })
                    .group_drag_over::<TabBarDrag>(group, move |this| this.bg(drop_color)),
            ),
        )
        .on_drop::<TabBarDrag>(move |drag, window, cx| {
            if drag.bar != bar {
                return;
            }
            let after = *drop_after.read(cx);
            on_reorder(
                drag.from,
                Self::reorder_to(drag.from, ix, after),
                window,
                cx,
            );
        })
    }

    /// Render the sliding indicator element for animated tab switching.
    ///
    /// Returns the indicator element, its left edge from the start edge of the
    /// first tab (which the caller applies), and the current animation `epoch`,
    /// which increments on every tab switch. Tabs key their own transitions
    /// (e.g. text color fade) on this epoch so they restart in sync with the
    /// indicator slide.
    fn render_indicator(
        &self,
        bounds_rc: &Option<Rc<RefCell<TabIndicatorBounds>>>,
        corners: &StyleRefinement,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(gpui::Div, Pixels, u64)> {
        let has_indicator = matches!(
            self.variant,
            TabVariant::Segmented | TabVariant::Pill | TabVariant::Underline
        );
        let num_tabs = self.children.len();
        let selected_ix = self.selected_index.unwrap_or(usize::MAX);

        if !(has_indicator && num_tabs > 0 && selected_ix < num_tabs) {
            return None;
        }

        let prev_key = format!("{}-tab-prev", self.id);
        let anim_key = format!("{}-tab-anim", self.id);
        let init_key = format!("{}-tab-init", self.id);

        let prev_selected = window.use_keyed_state(prev_key, cx, |_, _| selected_ix);
        // (to_left, to_width, epoch)
        let anim_params = window.use_keyed_state(anim_key, cx, |_, _| (px(0.), px(0.), 0u64));
        let initialized = window.use_keyed_state(init_key, cx, |_, _| false);

        // First frame: trigger re-render to capture bounds via on_prepaint
        if !*initialized.read(cx) {
            initialized.update(cx, |v, _| *v = true);
        }

        self.update_anim_params(selected_ix, bounds_rc, &prev_selected, &anim_params, cx);

        let (to_left, to_width, epoch) = *anim_params.read(cx);
        if let Some(rc) = bounds_rc {
            rc.borrow_mut().placed = (to_left, to_width);
        }
        if to_width <= px(0.) {
            return None;
        }

        // The springs hold the indicator's own position and velocity, so a tab
        // switched again mid-slide is redirected from where the indicator
        // actually is rather than restarted from the tab it left.
        let indicator_key = format!("{}-tab-indicator", self.id);
        let left = spring(
            (indicator_key.clone(), "left"),
            to_left,
            cx.theme().motion_tokens().spring_move,
            window,
            cx,
        );
        let width = spring(
            (indicator_key, "width"),
            to_width,
            cx.theme().motion_tokens().spring_move,
            window,
            cx,
        );

        let disabled = self
            .children
            .get(selected_ix)
            .is_some_and(|tab| tab.disabled);
        let variant = self.variant;
        let size = self.size;
        let inner_height = variant.inner_height(size);
        let inner_radius = variant.inner_radius(size, cx);

        let indicator = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(width)
            .when(disabled && variant != TabVariant::Segmented, |this| {
                this.opacity(DISABLED_OPACITY)
            })
            .map(|el| match variant {
                TabVariant::Segmented => el.flex().items_center().child(
                    div()
                        .w_full()
                        .h(inner_height)
                        .bg(cx.theme().tokens.background)
                        .rounded(inner_radius)
                        .refine_style(corners)
                        .shadow(raised_shadow())
                        // Composited over the bar, as a translucent fill would
                        // let the shadow show through.
                        .when(disabled, |this| {
                            let fill = cx.theme().background.opacity(DISABLED_OPACITY);
                            this.bg(cx.theme().tab_bar_segmented.blend(fill)).shadow(
                                raised_shadow()
                                    .into_iter()
                                    .map(|shadow| BoxShadow {
                                        color: shadow.color.opacity(DISABLED_OPACITY),
                                        ..shadow
                                    })
                                    .collect(),
                            )
                        }),
                ),
                TabVariant::Pill => el.flex().items_center().child(
                    div()
                        .size_full()
                        .bg(cx.theme().tokens.primary)
                        .rounded(cx.theme().radius_full())
                        .refine_style(corners),
                ),
                TabVariant::Underline => el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.))
                        .bg(cx.theme().tokens.primary),
                ),
                _ => el,
            });

        Some((indicator, left, epoch))
    }

    /// Update animation parameters based on current and previous selection.
    fn update_anim_params(
        &self,
        selected_ix: usize,
        bounds_rc: &Option<Rc<RefCell<TabIndicatorBounds>>>,
        prev_selected: &gpui::Entity<usize>,
        anim_params: &gpui::Entity<(Pixels, Pixels, u64)>,
        cx: &mut App,
    ) {
        let rc = match bounds_rc {
            Some(rc) => rc,
            None => return,
        };

        let prev_ix = *prev_selected.read(cx);
        let bounds = rc.borrow();
        let container = bounds.container;

        if container.size.width == px(0.) {
            if prev_ix != selected_ix {
                prev_selected.update(cx, |v, _| *v = selected_ix);
            }
            return;
        }

        let place = bounds.place(selected_ix);

        if prev_ix != selected_ix {
            if let Some((left, width)) = place {
                // Only a switch away from a tab that still exists restarts the
                // tabs' own epoch-keyed transitions.
                let epoch = anim_params.read(cx).2;
                let epoch = match bounds.tabs.get(prev_ix) {
                    Some(_) => epoch + 1,
                    None => epoch,
                };
                anim_params.update(cx, |v, _| *v = (left, width, epoch));
            }
            drop(bounds);
            prev_selected.update(cx, |v, _| *v = selected_ix);
            return;
        }

        if let Some((left, width)) = place {
            let (to_left, to_width, epoch) = *anim_params.read(cx);

            if left != to_left || width != to_width {
                anim_params.update(cx, |v, _| *v = (left, width, epoch));
            }
        }
    }
}

impl Styled for TabBar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Sizable for TabBar {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for TabBar {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let default_gap = match self.size {
            Size::Small | Size::XSmall => rems(0.5),
            Size::Large => rems(1.),
            _ => rems(0.75),
        };
        let (bg, paddings, gap): (Background, _, _) = match self.variant {
            TabVariant::Tab => {
                let padding = Edges::all(Rems::ZERO);
                (cx.theme().tokens.tab_bar.into(), padding, Rems::ZERO)
            }
            TabVariant::Outline => {
                let padding = Edges::all(Rems::ZERO);
                (cx.theme().transparent.into(), padding, default_gap)
            }
            TabVariant::Pill => {
                let padding = Edges::all(Rems::ZERO);
                (cx.theme().transparent.into(), padding, rems(0.25))
            }
            TabVariant::Segmented => {
                let padding_x = match self.size {
                    Size::XSmall => rems(0.125),
                    Size::Small => rems(0.1875),
                    _ => rems(0.25),
                };
                let padding = Edges {
                    left: padding_x,
                    right: padding_x,
                    ..Default::default()
                };

                (
                    cx.theme().tokens.tab_bar_segmented.into(),
                    padding,
                    rems(0.125),
                )
            }
            TabVariant::Underline => {
                // This gap is same as the tab inner_paddings
                let gap = match self.size {
                    Size::XSmall => rems(0.625),
                    Size::Small => rems(0.75),
                    Size::Large => rems(1.25),
                    _ => rems(1.),
                };

                (cx.theme().transparent.into(), Edges::all(Rems::ZERO), gap)
            }
            TabVariant::Folder => (
                cx.theme().tokens.tab_bar.into(),
                Edges::all(Rems::ZERO),
                FOLDER_TAB_GAP,
            ),
        };
        let overhang = self.variant.overhang(self.size, cx);
        // Inside the tabs rather than on the bar, so the bar's prefix and
        // suffix center on the full height like the tabs' content does.
        let tabs_top_padding = match self.variant {
            TabVariant::Folder => FolderTabMetrics::new(self.size, cx).top_padding,
            _ => Rems::ZERO,
        };

        let has_indicator = matches!(
            self.variant,
            TabVariant::Segmented | TabVariant::Pill | TabVariant::Underline
        );
        let num_tabs = self.children.len();
        let rtl = LayoutDirection::global(cx).is_rtl();

        // Bounds tracking for tab indicator animation.
        // Uses Rc<RefCell> to avoid triggering re-renders from prepaint writes.
        let bounds_rc = if has_indicator && num_tabs > 0 {
            let rc: Rc<RefCell<TabIndicatorBounds>> = window
                .use_keyed_state(format!("{}-tab-bounds", self.id), cx, |_, _| {
                    Rc::new(RefCell::new(TabIndicatorBounds::new(num_tabs, rtl)))
                })
                .read(cx)
                .clone();
            rc.borrow_mut().resize(num_tabs, rtl);
            Some(rc)
        } else {
            None
        };

        // Without a tracked handle the bar still needs one to reveal a clicked tab.
        let scroll_handle = self.scroll_handle.clone().unwrap_or_else(|| {
            window
                .use_keyed_state(format!("{}-scroll", self.id), cx, |_, _| {
                    ScrollHandle::new()
                })
                .read(cx)
                .clone()
        });
        // The strip lays its tabs out left to right even in a right-to-left
        // bar, where the rendered order is reversed so the first tab sits at
        // the right end. Show that end on the first laid-out frame, as a
        // left-to-right bar shows its left end.
        if rtl {
            let start = window.use_keyed_state(format!("{}-rtl-start", self.id), cx, |_, _| {
                RtlStart::Pending
            });
            let phase = *start.read(cx);
            if phase != RtlStart::Started {
                if scroll_handle.bounds().size.width > px(0.) {
                    let max = scroll_handle.max_offset().x;
                    let offset = scroll_handle.offset();
                    if max > px(0.) && offset.x == px(0.) {
                        scroll_handle.set_offset(point(-max, offset.y));
                    }
                    start.update(cx, |start, _| *start = RtlStart::Started);
                } else if phase == RtlStart::Pending {
                    // Nothing is laid out yet, so there is no end to show.
                    // A view nothing changed may not render again on its
                    // own, so ask for the frame that lays the strip out.
                    start.update(cx, |start, _| *start = RtlStart::Asked);
                    let view = window.current_view();
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
            }
        }
        // Overflow is read from the last layout. When it changes, render once
        // more so the button follows; showing it only narrows the strip, so
        // the state settles instead of flipping back and forth.
        if self.menu_when_overflowing && !self.menu {
            let overflowing = scroll_handle.max_offset().x > px(0.);
            self.menu = overflowing;
            let shown = window.use_keyed_state(format!("{}-menu-shown", self.id), cx, |_, _| false);
            let was_shown = *shown.read(cx);
            shown.update(cx, |shown, _| *shown = overflowing);
            let old_width = scroll_handle.bounds().size.width;
            // Right to left the button sits at the start edge, so showing or
            // hiding it moves the strip's left edge. Keep the tabs where they
            // were on screen, as a left-to-right bar does without help.
            let shift = rtl && was_shown != overflowing && old_width > px(0.);
            let handle = scroll_handle.clone();
            let view = window.current_view();
            window.on_next_frame(move |_, cx| {
                if shift {
                    let delta = handle.bounds().size.width - old_width;
                    let offset = handle.offset();
                    let x = (offset.x + delta).clamp(-handle.max_offset().x, px(0.));
                    handle.set_offset(point(x, offset.y));
                    cx.notify(view);
                } else if (handle.max_offset().x > px(0.)) != overflowing {
                    cx.notify(view);
                }
            });
        }
        let has_suffix_or_menu = self.suffix.is_some() || self.menu;
        let reveal = TabReveal {
            spring_id: format!("{}-reveal", self.id).into(),
            target: window.use_keyed_state(format!("{}-reveal", self.id), cx, |_, _| None),
            scroll_handle: scroll_handle.clone(),
            view: window.current_view(),
            peek: match self.size {
                Size::XSmall | Size::Small => px(24.),
                Size::Large => px(40.),
                _ => px(32.),
            },
            num_tabs,
            rtl,
            leading: usize::from(rtl && has_suffix_or_menu),
        };
        reveal.advance(window, cx);

        let padding_x = paddings.left;
        // The indicator takes the corners the caller set on the selected tab.
        let selected_corners = self
            .selected_index
            .and_then(|ix| self.children.get_mut(ix))
            .map(Tab::caller_corners)
            .unwrap_or_default();
        let indicator = self.render_indicator(&bounds_rc, &selected_corners, window, cx);
        let indicator_epoch = indicator.as_ref().map(|(_, _, epoch)| *epoch).unwrap_or(0);
        let first_tab = Rc::new(Cell::new(None));
        let mut indicator_element = indicator.map(|(el, left, _)| {
            if rtl {
                RtlIndicatorPart {
                    first_tab: first_tab.clone(),
                    indicator: Some((el.left_0().into_any_element(), left)),
                }
                .into_any_element()
            } else {
                el.left(left).into_any_element()
            }
        });
        let indicator_ready = indicator_element.is_some();
        // The indexes of the tabs at the left and right ends, which are laid
        // out, prepainted and painted first and last.
        let (left_ix, right_ix) = if rtl {
            (num_tabs.saturating_sub(1), 0)
        } else {
            (0, num_tabs.saturating_sub(1))
        };

        let view = window.current_view();
        let mut menu_items: Vec<TabMenuItem> = Vec::with_capacity(num_tabs);
        let selected_index = self.selected_index;
        let tabs = self.base;
        let mut rendered_tabs = Vec::with_capacity(self.children.len());
        let max_width = self.max_width;
        // A hovered folder tab shows its fill and hides the separators beside
        // it, one of which belongs to its neighbor, so the bar tracks the hover.
        let hovered_tab = (self.variant == TabVariant::Folder).then(|| {
            window.use_keyed_state(format!("{}-tab-hovered", self.id), cx, |_, _| None::<usize>)
        });
        let hovered_ix = hovered_tab.as_ref().and_then(|state| *state.read(cx));
        let has_shape = |ix| selected_index == Some(ix) || hovered_ix == Some(ix);
        // Which half of the drop target the pointer is on: updated by each
        // move of a tab drag, read back on the drop.
        let drop_after = self
            .on_reorder
            .is_some()
            .then(|| window.use_keyed_state(format!("{}-drop-after", self.id), cx, |_, _| false));

        for (ix, child) in self.children.into_iter().enumerate() {
            let meta_label = child.label.clone();
            menu_items.push(TabMenuItem {
                label: meta_label.clone(),
                icon: child.icon.clone(),
                title: child.menu_title.clone(),
                disabled: child.disabled,
                on_click: None,
            });
            let tab_bar_prefix = child.tab_bar_prefix.unwrap_or(true);
            let mut tab = child
                .ix(ix)
                .set_position(ix + 1, num_tabs)
                .tab_bar_prefix(tab_bar_prefix)
                .max_width(max_width)
                .with_variant(self.variant)
                .with_size(self.size);
            tab.indicator_active = has_indicator;
            tab.indicator_ready = indicator_ready;
            tab.indicator_epoch = indicator_epoch;
            tab.hovered = hovered_ix == Some(ix);
            tab.separator = self.variant == TabVariant::Folder
                && ix + 1 < num_tabs
                && !has_shape(ix)
                && !has_shape(ix + 1);
            let disabled = tab.disabled;
            let mut tab = tab
                .when_some(selected_index, |tab, selected_index| {
                    tab.selected(selected_index == ix)
                })
                .map(|mut tab| {
                    // The bar's callback replaces the tab's own.
                    let on_click: Option<TabClickHandler> = match self.on_click.clone() {
                        Some(on_click) => {
                            Some(Rc::new(move |_, window, cx| on_click(&ix, window, cx)))
                        }
                        None => tab.on_click.take(),
                    };
                    tab.on_click = on_click.map(|on_click| {
                        let reveal = reveal.clone();
                        Rc::new(
                            move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                                reveal.reveal(ix, cx);
                                on_click(event, window, cx)
                            },
                        ) as TabClickHandler
                    });
                    tab
                });
            // The overflow menu item runs the same handler as the visible tab:
            // the bar's callback when set, otherwise the tab's own.
            if let Some(item) = menu_items.last_mut() {
                item.on_click = tab.on_click.clone();
            }
            // The wrapper below is the flex item the bar lays out, so a tab's
            // own `flex_grow` / `flex_basis` (e.g. `flex_1()`) must size it.
            let flex_grow = tab.style().flex_grow;
            let flex_basis = tab.style().flex_basis;
            // Behind the tab, so that its focus ring shows on top.
            let folder_fill = tab.folder_fill(cx).map(|paint| {
                let bounds = Rc::new(Cell::new(None));
                tab.fill_bounds = Some(bounds.clone());
                let mut layer = div().absolute().child(canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        if let Some(bounds) = bounds.get() {
                            paint(bounds, window);
                        }
                    },
                ));
                layer.style().opacity = tab.style().opacity;
                layer.style().visibility = tab.style().visibility;
                layer
            });
            // In RTL the strip runs from the right: the last tab, laid out
            // first, takes the free space before it. An auto margin collapses
            // to zero once the tabs overflow, so they still scroll from the
            // origin rather than past the left edge of the viewport.
            let push_end = rtl && !has_suffix_or_menu && ix + 1 == num_tabs;
            // A plain tab is the flex item itself, so it takes the push.
            let tab = tab.when(
                push_end && bounds_rc.is_none() && hovered_tab.is_none(),
                |this| this.ml_auto(),
            );
            // Drag reorder rides on the tab itself: the base tab stops a
            // left-button press from reaching a parent element, so a
            // wrapping element would never see the press that starts the
            // drag. Disabled tabs never start a drag or act as a drop
            // target; a release over one is ignored.
            let tab = if let Some((on_reorder, drop_after)) = self
                .on_reorder
                .as_ref()
                .zip(drop_after.as_ref())
                .filter(|_| !disabled)
            {
                Self::attach_drag_reorder(
                    on_reorder.clone(),
                    drop_after.clone(),
                    rtl,
                    ix,
                    meta_label,
                    tab,
                    cx,
                )
            } else {
                tab
            };
            let tab = match self.context_menu.clone() {
                Some(build) => tab
                    .context_menu(move |menu, window, cx| build(ix, menu, window, cx))
                    .into_any_element(),
                None => tab.into_any_element(),
            };
            let rendered = if let Some(ref rc) = bounds_rc {
                let rc = rc.clone();
                // `tabs-inner` is tracked by `ScrollHandle`, which indexes its
                // direct children. Keep the indicator inside the tab painted
                // first so only logical tabs occupy those indices, and every
                // tab is painted over it.
                div()
                    .flex_shrink_0()
                    .map(|mut this| {
                        this.style().flex_grow = flex_grow;
                        this.style().flex_basis = flex_basis;
                        this
                    })
                    .when(push_end, |this| this.ml_auto())
                    .on_prepaint(move |bounds, window, _| {
                        let mut measured = rc.borrow_mut();
                        if let Some(slot) = measured.tabs.get_mut(ix) {
                            *slot = bounds;
                        }
                        // Render places the indicator from the bounds an
                        // earlier frame measured, and a view that nothing
                        // changed may not render again. When the selected tab
                        // is measured elsewhere than its indicator (on the
                        // bar's first frame above all), render the view again
                        // on the next frame. The tab at the right end is the
                        // last one this frame measures. Not while the bar has
                        // no width: render leaves the indicator where it was
                        // then.
                        if ix == right_ix && measured.container.size.width > px(0.) {
                            let place = selected_index.and_then(|ix| measured.place(ix));
                            if place.is_some_and(|place| place != measured.placed) {
                                window.on_next_frame(move |_, cx| cx.notify(view));
                            }
                        }
                    })
                    .relative()
                    .when(ix == left_ix, |this| {
                        this.when_some(indicator_element.take(), |this, indicator| {
                            this.child(indicator)
                        })
                    })
                    .when(rtl && indicator_ready && ix == 0, |this| {
                        this.child(RtlIndicatorPart {
                            first_tab: first_tab.clone(),
                            indicator: None,
                        })
                    })
                    .child(tab)
                    .into_any_element()
            } else if let Some(hovered_tab) = hovered_tab.clone() {
                div()
                    .id(("folder-tab", ix))
                    .flex_shrink_0()
                    .map(|mut this| {
                        this.style().flex_grow = flex_grow;
                        this.style().flex_basis = flex_basis;
                        this
                    })
                    .when(push_end, |this| this.ml_auto())
                    .when(!disabled, |this| {
                        this.on_hover(move |hovered, _, cx| {
                            hovered_tab.update(cx, |state, cx| {
                                let next = match *hovered {
                                    true => Some(ix),
                                    false if *state == Some(ix) => None,
                                    false => *state,
                                };
                                if next != *state {
                                    *state = next;
                                    cx.notify();
                                }
                            });
                        })
                    })
                    .relative()
                    .children(folder_fill)
                    .child(tab)
                    .into_any_element()
            } else {
                tab
            };
            rendered_tabs.push(rendered);
        }
        // `ScrollHandle` indexes the strip's children in layout order, which
        // `TabReveal::item` maps back to tab indices.
        if rtl {
            rendered_tabs.reverse();
        }
        // Left to right the empty space is a direct item of the strip, so one
        // that grows (the dock's drop target past the last tab) fills the rest
        // of the bar at full height. Right to left it needs a wrapper for the
        // auto margin that pushes the tabs to the end; the wrapper stretches so
        // the space keeps the bar's height.
        let last_empty_space = has_suffix_or_menu.then(|| {
            if rtl {
                div()
                    .flex()
                    .flex_shrink_0()
                    .self_stretch()
                    .ml_auto()
                    .child(self.last_empty_space)
                    .into_any_element()
            } else {
                self.last_empty_space
            }
        });

        tabs.group("tab-bar")
            .relative()
            // Prefix, tabs, overflow menu and suffix read from the start edge.
            .flex_row_dir(cx)
            .items_center()
            .bg(bg)
            .text_color(cx.theme().tab_foreground)
            .when(
                self.variant == TabVariant::Underline || self.variant == TabVariant::Tab,
                |this| {
                    this.child(
                        div()
                            .id("border-b")
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .size_full()
                            .border_b_1()
                            .border_color(cx.theme().border),
                    )
                },
            )
            .rounded(self.variant.tab_bar_radius(self.size, cx))
            .paddings(paddings)
            .refine_style(&self.style)
            .when_some(self.prefix, |this, prefix| this.child(prefix))
            .child(
                h_flex()
                    .id("tabs")
                    .flex_1()
                    .min_w_0()
                    .mx(-padding_x)
                    .px(padding_x)
                    .overflow_x_hidden()
                    // `on_prepaint` adds a canvas child. Keep that helper on
                    // the non-scrolling wrapper so it cannot shift tab indices.
                    .when_some(bounds_rc.clone(), |this, rc| {
                        this.on_prepaint(move |bounds, _, _| {
                            rc.borrow_mut().container = bounds;
                        })
                    })
                    .child(
                        h_flex()
                            .id("tabs-inner")
                            // Fill the bar so tabs can grow into the free space;
                            // as a scroll container it still shrinks below its content.
                            .flex_1()
                            // Keep the scroll viewport inside the wrapper padding so
                            // explicit reveals leave space at both ends of the bar.
                            .relative()
                            // Room for the end tabs' curves inside the viewport.
                            .px(overhang)
                            .pt(tabs_top_padding)
                            .gap(gap)
                            .overflow_x_scroll()
                            .lock_scroll_axis()
                            .track_scroll(&scroll_handle)
                            .map(|this| {
                                if rtl {
                                    this.children(last_empty_space).children(rendered_tabs)
                                } else {
                                    this.children(rendered_tabs).children(last_empty_space)
                                }
                            }),
                    )
                    // Outside the tracked children so tab indices stay unchanged.
                    .child(ScrollableMask::vertical_wheel(&scroll_handle)),
            )
            .when(self.menu, |this| {
                this.child(
                    Button::new("more")
                        .debug_selector(|| "tab-bar-menu".into())
                        .xsmall()
                        .ghost()
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut this, _, _| {
                            this = this.scrollable(true);
                            for (ix, item) in menu_items.iter().enumerate() {
                                let base = if let Some(label) = item.label.clone() {
                                    PopupMenuItem::new(label)
                                } else if let Some(icon) = item.icon.clone() {
                                    PopupMenuItem::element(move |_, _| icon.clone())
                                } else if let Some(title) = item.title.clone() {
                                    // Cut a long title as a label row does.
                                    PopupMenuItem::element(move |window, cx| {
                                        div().flex_1().min_w_0().truncate().child(title(window, cx))
                                    })
                                } else {
                                    PopupMenuItem::new(t!("Dock.Unnamed"))
                                };
                                this = this.item(
                                    base.checked(selected_index == Some(ix))
                                        .disabled(item.disabled)
                                        .when_some(item.on_click.clone(), |this, on_click| {
                                            this.on_click(move |event, window, cx| {
                                                on_click(event, window, cx)
                                            })
                                        }),
                                );
                            }

                            this
                        })
                        .anchor(Anchor::TopRight),
                )
            })
            .when_some(self.suffix, |this, suffix| this.child(suffix))
    }
}

type TabClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// What the overflow menu needs to list a tab.
struct TabMenuItem {
    label: Option<SharedString>,
    icon: Option<Icon>,
    title: Option<TabMenuTitle>,
    disabled: bool,
    on_click: Option<TabClickHandler>,
}

/// The drag payload for reordering bar tabs. Only its `from` index travels,
/// because the bar is stateless: the drop target resolves the destination
/// against the caller's list through [`TabBar::on_reorder`]. The index counts
/// in the tabs of `bar`, so only that bar takes the drop.
struct TabBarDrag {
    bar: EntityId,
    from: usize,
}

/// The ghost that follows the cursor while a bar tab is dragged. It is part
/// of [`TabBar::on_reorder`] — it has no flag of its own, and its look
/// follows the dock's `DragPanelPreview`.
struct TabBarDragPreview {
    label: Option<SharedString>,
    size: Size,
}

impl Render for TabBarDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "tab-bar-drag-preview".into())
            .cursor_grab()
            .px_3()
            .py_1()
            // GPUI draws the preview outside `Root`, which sets the font of
            // everything else in the window.
            .font_family(cx.theme().font_family.clone())
            .map(|this| tab_text_size(this, self.size))
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .bg(cx.theme().tokens.tab_active)
            .text_color(cx.theme().tab_foreground)
            .opacity(0.75)
            .map(|this| match self.label.clone() {
                Some(label) => this.max_w(DRAG_PREVIEW_MAX_WIDTH).truncate().child(label),
                // Nothing to fit, as for a tab with only an icon.
                None => this.w_24(),
            })
    }
}

/// Scrolls a clicked tab into view, the way an `NSScrollView` reveals a
/// clicked row, and leaves part of the tab beyond it showing so the strip
/// visibly continues. Only a click starts this; selection, tab and layout
/// changes leave the offset where the user put it.
#[derive(Clone)]
struct TabReveal {
    spring_id: SharedString,
    /// The offset a reveal is travelling to, while one is.
    target: Entity<Option<RevealTarget>>,
    scroll_handle: ScrollHandle,
    view: EntityId,
    /// How much of the neighbouring tab stays visible.
    peek: Pixels,
    num_tabs: usize,
    /// Whether the strip is laid out right to left, last tab first.
    rtl: bool,
    /// Strip children before the tabs: the trailing space in RTL.
    leading: usize,
}

/// How far showing the first tab of a right-to-left strip has got.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum RtlStart {
    /// No frame has laid the strip out yet.
    #[default]
    Pending,
    /// The frame that lays the strip out was asked for.
    Asked,
    /// The strip was laid out, and its end shown.
    Started,
}

#[derive(Clone, Copy)]
struct RevealTarget {
    to: Pixels,
    /// The offset the previous frame set, `None` before the first frame.
    last: Option<Pixels>,
}

impl TabReveal {
    fn reveal(&self, ix: usize, cx: &mut App) {
        let Some(to) = self.offset_revealing(ix) else {
            return;
        };
        let running = self.target.read(cx).is_some();
        if !running && to == self.scroll_handle.offset().x {
            return;
        }
        self.target.update(cx, |target, _| match target {
            // Retargeting keeps the spring's velocity.
            Some(target) => target.to = to,
            None => *target = Some(RevealTarget { to, last: None }),
        });
        cx.notify(self.view);
    }

    /// The laid-out bounds of tab `ix`, which sits at a mirrored child index
    /// in a right-to-left strip.
    fn item(&self, ix: usize) -> Option<Bounds<Pixels>> {
        if ix >= self.num_tabs {
            return None;
        }
        let child = match self.rtl {
            false => ix,
            true => self.leading + self.num_tabs - 1 - ix,
        };
        self.scroll_handle.bounds_for_item(child)
    }

    /// The horizontal offset that shows tab `ix` and `peek` of each neighbour,
    /// moving as little as possible. The tab itself wins on a narrow bar.
    fn offset_revealing(&self, ix: usize) -> Option<Pixels> {
        let handle = &self.scroll_handle;
        let viewport = handle.bounds();
        let tab = self.item(ix)?;
        let max = handle.max_offset().x;
        // The tabs physically left and right of `ix`: its previous and next
        // tab, swapped in a right-to-left strip.
        let (left_ix, right_ix) = match self.rtl {
            false => (ix.checked_sub(1), Some(ix + 1)),
            true => (Some(ix + 1), ix.checked_sub(1)),
        };
        // Child bounds are laid out unscrolled: content at x is on screen at
        // x + offset, so the visible content spans `viewport - offset`.
        let want_left = match left_ix.and_then(|ix| self.item(ix)) {
            Some(prev) => (prev.right() - self.peek).max(prev.left()),
            None => viewport.left(),
        };
        let want_right = match right_ix.and_then(|ix| self.item(ix)) {
            Some(next) => (next.left() + self.peek).min(next.right()),
            None => viewport.right() + max,
        };

        let mut offset = handle.offset().x;
        let show_left = |offset: &mut Pixels, left: Pixels| {
            if left < viewport.left() - *offset {
                *offset = viewport.left() - left;
            }
        };
        let show_right = |offset: &mut Pixels, right: Pixels| {
            if right > viewport.right() - *offset {
                *offset = viewport.right() - right;
            }
        };
        // Whichever is applied last wins: the neighbour the click heads
        // toward over the one behind it, and the tab over both.
        if tab.center().x + offset > viewport.center().x {
            show_left(&mut offset, want_left);
            show_right(&mut offset, want_right);
        } else {
            show_right(&mut offset, want_right);
            show_left(&mut offset, want_left);
        }
        // The tab itself wins on a narrow bar, from its start edge: the left
        // edge left to right, the right edge right to left.
        if self.rtl {
            show_left(&mut offset, tab.left());
            show_right(&mut offset, tab.right());
        } else {
            show_right(&mut offset, tab.right());
            show_left(&mut offset, tab.left());
        }
        Some(offset.min(px(0.)).max(-max))
    }

    /// Steps a running reveal by one frame.
    fn advance(&self, window: &mut Window, cx: &mut App) {
        let Some(target) = *self.target.read(cx) else {
            return;
        };
        let offset = self.scroll_handle.offset();
        // A wheel or trackpad scroll since the last frame hands the strip back.
        if target.last.is_some_and(|last| last != offset.x) {
            self.target.update(cx, |target, _| *target = None);
            return;
        }

        let policy = cx.theme().motion_tokens().spring_move;
        if target.last.is_none() {
            // Start from where the strip is, not where a previous reveal ended.
            spring(
                self.spring_id.clone(),
                offset.x,
                policy.with_travel(false),
                window,
                cx,
            );
        }
        let x = spring(self.spring_id.clone(), target.to, policy, window, cx);
        self.scroll_handle.set_offset(point(x, offset.y));
        self.target.update(cx, |state, _| {
            *state = (x != target.to).then_some(RevealTarget {
                last: Some(x),
                ..target
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use gpui::{Context, Modifiers, MouseButton, MouseUpEvent, Render, TestAppContext};

    use super::*;
    use crate::scroll::ScrollableElement as _;

    struct Harness {
        group_handler: bool,
        disabled: bool,
        child_clicks: Rc<Cell<usize>>,
        group_clicks: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let child_clicks = self.child_clicks.clone();
            let group_clicks = self.group_clicks.clone();
            TabBar::new("tabs")
                .w(px(240.))
                .child(
                    Tab::new()
                        .debug_selector(|| "first-tab".into())
                        .disabled(self.disabled)
                        .label("First")
                        .on_click(move |_, _, _| child_clicks.set(child_clicks.get() + 1)),
                )
                .when(self.group_handler, |tabs| {
                    tabs.on_click(move |ix, _, _| group_clicks.set(*ix + 1))
                })
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        group_handler: bool,
        disabled: bool,
    ) -> (
        &mut gpui::VisualTestContext,
        Rc<Cell<usize>>,
        Rc<Cell<usize>>,
    ) {
        cx.update(crate::theme::init);
        let child_clicks = Rc::new(Cell::new(0));
        let group_clicks = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let child_clicks = child_clicks.clone();
            let group_clicks = group_clicks.clone();
            move |_, _| Harness {
                group_handler,
                disabled,
                child_clicks,
                group_clicks,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, child_clicks, group_clicks)
    }

    #[gpui::test]
    fn group_callback_overrides_child_callback(cx: &mut TestAppContext) {
        let (cx, child_clicks, group_clicks) = harness(cx, true, false);
        let position = cx.debug_bounds("first-tab").unwrap().center();
        cx.simulate_click(position, Modifiers::default());
        assert_eq!(child_clicks.get(), 0);
        assert_eq!(group_clicks.get(), 1);
    }

    #[gpui::test]
    fn child_callback_is_preserved_without_group_callback(cx: &mut TestAppContext) {
        let (cx, child_clicks, group_clicks) = harness(cx, false, false);
        let position = cx.debug_bounds("first-tab").unwrap().center();
        cx.simulate_click(position, Modifiers::default());
        assert_eq!(child_clicks.get(), 1);
        assert_eq!(group_clicks.get(), 0);
    }

    #[gpui::test]
    fn disabled_tab_suppresses_child_and_group_callbacks(cx: &mut TestAppContext) {
        let (cx, child_clicks, group_clicks) = harness(cx, true, true);
        let position = cx.debug_bounds("first-tab").unwrap().center();
        cx.simulate_click(position, Modifiers::default());
        assert_eq!(child_clicks.get(), 0);
        assert_eq!(group_clicks.get(), 0);
    }

    struct MenuHarness {
        group_handler: bool,
        clicks: Rc<RefCell<Vec<String>>>,
        events: Rc<RefCell<Vec<ClickEvent>>>,
    }

    impl Render for MenuHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let events = self.events.clone();
            let tab = |label: &'static str, clicks: Rc<RefCell<Vec<String>>>| {
                let events = events.clone();
                Tab::new()
                    .debug_selector(move || format!("{label}-tab"))
                    .label(label)
                    .on_click(move |event, _, _| {
                        clicks.borrow_mut().push(format!("tab {label}"));
                        events.borrow_mut().push(event.clone());
                    })
            };
            let clicks = self.clicks.clone();
            div().size_full().child(
                TabBar::new("menu-tabs")
                    .w(px(240.))
                    .menu(true)
                    .child(tab("First", self.clicks.clone()))
                    .child(tab("Second", self.clicks.clone()))
                    .when(self.group_handler, |tabs| {
                        tabs.on_click(move |ix, _, _| clicks.borrow_mut().push(format!("bar {ix}")))
                    }),
            )
        }
    }

    struct OverflowHarness {
        tabs: usize,
    }

    impl Render for OverflowHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                TabBar::new("overflow-tabs")
                    .w(px(240.))
                    .menu_when_overflowing()
                    .children((0..self.tabs).map(|ix| Tab::new().label(format!("Tab {ix}")))),
            )
        }
    }

    #[gpui::test]
    fn overflow_menu_shows_only_when_tabs_do_not_fit(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|_, _| OverflowHarness { tabs: 2 });
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    // Tests have no frame loop: deliver the next-frame check
                    // that re-renders once the overflow changes.
                    window.simulate_next_frame(cx);
                });
                cx.run_until_parked();
            }
        };
        settle(cx);
        assert!(cx.debug_bounds("tab-bar-menu").is_none());

        view.update(cx, |view, cx| {
            view.tabs = 20;
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("tab-bar-menu").is_some());

        view.update(cx, |view, cx| {
            view.tabs = 2;
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("tab-bar-menu").is_none());
    }

    /// Opens the overflow menu and activates its first item.
    fn choose_first_menu_item(
        group_handler: bool,
        activate: impl FnOnce(&mut gpui::VisualTestContext),
        cx: &mut TestAppContext,
    ) -> (Vec<String>, Vec<ClickEvent>) {
        cx.update(crate::init);
        let clicks = Rc::new(RefCell::new(Vec::new()));
        let events = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let clicks = clicks.clone();
            let events = events.clone();
            move |_, _| MenuHarness {
                group_handler,
                clicks,
                events,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let tab = cx.debug_bounds("First-tab").unwrap();
        // The menu button is the last thing in the 240px bar.
        let more = point(px(232.), tab.center().y);
        cx.simulate_mouse_down(more, MouseButton::Left, Modifiers::default());
        cx.simulate_event(MouseUpEvent {
            position: more,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        activate(cx);
        cx.run_until_parked();
        (clicks.borrow().clone(), events.borrow().clone())
    }

    #[gpui::test]
    fn overflow_menu_runs_the_tab_callback_without_a_bar_callback(cx: &mut TestAppContext) {
        assert_eq!(
            choose_first_menu_item(false, |cx| cx.simulate_keystrokes("down enter"), cx).0,
            vec!["tab First".to_string()]
        );
    }

    #[gpui::test]
    fn overflow_menu_prefers_the_bar_callback(cx: &mut TestAppContext) {
        assert_eq!(
            choose_first_menu_item(true, |cx| cx.simulate_keystrokes("down enter"), cx).0,
            vec!["bar 0".to_string()]
        );
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn overflow_menu_preserves_pointer_events_and_keyboard_activation(cx: &mut TestAppContext) {
        let position = Cell::new(point(px(0.), px(0.)));
        let (clicks, events) = choose_first_menu_item(
            false,
            |cx| {
                let item = cx.update(|window, _| {
                    gpui_base::test_support::find_all(window, &[], &ElementId::from(0usize))
                        .into_iter()
                        .find(|item| item.role() == Some(gpui::Role::MenuItem))
                        .expect("first overflow menu item")
                });
                position.set(item.bounds().center());
                cx.simulate_click(
                    position.get(),
                    Modifiers {
                        shift: true,
                        ..Modifiers::default()
                    },
                );
            },
            cx,
        );
        assert_eq!(clicks, vec!["tab First"]);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], ClickEvent::Mouse(_)));
        assert!(events[0].modifiers().shift);
        assert_eq!(events[0].mouse_position(), Some(position.get()));

        let (clicks, events) =
            choose_first_menu_item(false, |cx| cx.simulate_keystrokes("down enter"), cx);
        assert_eq!(clicks, vec!["tab First"]);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], ClickEvent::Keyboard(_)));
    }

    struct ContentHarness;

    impl Render for ContentHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            TabBar::new("content-tabs").w(px(320.)).child(
                Tab::new()
                    .prefix(div().debug_selector(|| "tab-prefix".into()).child("P"))
                    .child(div().debug_selector(|| "tab-child".into()).child("Content"))
                    .suffix(div().debug_selector(|| "tab-suffix".into()).child("S")),
            )
        }
    }

    #[gpui::test]
    fn prefix_content_and_suffix_keep_their_order(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let (_, cx) = cx.add_window_view(|_, _| ContentHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let prefix = cx.debug_bounds("tab-prefix").unwrap();
        let child = cx.debug_bounds("tab-child").unwrap();
        let suffix = cx.debug_bounds("tab-suffix").unwrap();
        assert!(prefix.origin.x < child.origin.x);
        assert!(child.origin.x < suffix.origin.x);
        assert!(prefix.size.width > px(0.));
        assert!(child.size.width > px(0.));
        assert!(suffix.size.width > px(0.));
    }

    struct DirectionHarness {
        suffix: bool,
    }

    impl Render for DirectionHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            TabBar::new("direction-tabs")
                .w(px(400.))
                .child(Tab::new().child(div().debug_selector(|| "rtl-tab-0".into()).child("A")))
                .child(Tab::new().child(div().debug_selector(|| "rtl-tab-1".into()).child("B")))
                .when(self.suffix, |this| {
                    this.suffix(div().debug_selector(|| "rtl-suffix".into()).child("S"))
                })
        }
    }

    #[gpui::test]
    fn tabs_start_from_the_right_in_rtl(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::theme::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
        });
        for suffix in [false, true] {
            let (_, cx) = cx.add_window_view(|_, _| DirectionHarness { suffix });
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let first = cx.debug_bounds("rtl-tab-0").unwrap();
            let second = cx.debug_bounds("rtl-tab-1").unwrap();
            assert!(second.right() < first.left(), "suffix: {suffix}");
            // The first tab sits against the start (right) edge of the bar.
            assert!(first.right() > px(360.), "suffix: {suffix}");
            if suffix {
                let suffix = cx.debug_bounds("rtl-suffix").unwrap();
                assert!(suffix.right() < second.left());
            }
        }
    }

    struct ScrollHarness {
        scroll_handle: ScrollHandle,
    }

    struct DynamicScrollHarness {
        scroll_handle: ScrollHandle,
        menu: bool,
        size: Size,
        tabs: usize,
        selected_index: usize,
    }

    struct ManualScrollHarness {
        scroll_handle: ScrollHandle,
        tabs: usize,
        selected_index: usize,
        label: &'static str,
        top: Pixels,
    }

    impl ScrollHarness {
        fn tabs() -> impl Iterator<Item = Tab> {
            (0..5).map(|ix| {
                Tab::new()
                    .w(px(60.))
                    .label(format!("Tab {ix}"))
                    .debug_selector(move || format!("tab-{ix}"))
            })
        }
    }

    impl Render for ScrollHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(100.)).child(
                TabBar::new("scrolling-tabs")
                    .w_full()
                    .segmented()
                    .menu(true)
                    .track_scroll(&self.scroll_handle)
                    .selected_index(4)
                    .children(Self::tabs()),
            )
        }
    }

    impl DynamicScrollHarness {
        fn tabs(&self) -> impl Iterator<Item = Tab> {
            (0..self.tabs).map(|ix| {
                Tab::new()
                    .w(px(60.))
                    .label(format!("Tab {ix}"))
                    .debug_selector(move || format!("dynamic-tab-{ix}"))
            })
        }
    }

    impl Render for DynamicScrollHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(100.))
                .debug_selector(|| "dynamic-bar".into())
                .child(
                    TabBar::new("dynamic-scrolling-tabs")
                        .with_size(self.size)
                        .w_full()
                        .segmented()
                        .menu(self.menu)
                        .track_scroll(&self.scroll_handle)
                        .selected_index(self.selected_index)
                        .children(self.tabs()),
                )
        }
    }

    impl ManualScrollHarness {
        fn tabs(&self) -> impl Iterator<Item = Tab> {
            let width = if self.label == "old" {
                px(60.)
            } else {
                px(120.)
            };
            let label = self.label;
            (0..self.tabs).map(move |ix| {
                Tab::new()
                    .w(width)
                    .label(format!("Tab {ix} {label}"))
                    .debug_selector(move || format!("manual-tab-{ix}"))
            })
        }
    }

    impl Render for ManualScrollHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(160.)).h(px(40.)).child(
                div().relative().top(self.top).w_full().child(
                    TabBar::new("manual-scrolling-tabs")
                        .w_full()
                        .segmented()
                        .menu(true)
                        .track_scroll(&self.scroll_handle)
                        .selected_index(self.selected_index)
                        .children(self.tabs()),
                ),
            )
        }
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn scrolling_to_a_tab_uses_logical_tab_indices(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let scroll_handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| ScrollHarness { scroll_handle }
        });

        draw(cx);
        draw(cx);
        assert_eq!(scroll_handle.offset().x, px(0.));
        scroll_handle.scroll_to_item(4);
        draw(cx);
        draw(cx);

        let viewport = scroll_handle.bounds();
        let last_tab = cx.debug_bounds("tab-4").unwrap();
        assert!(
            last_tab.left() >= viewport.left(),
            "last tab {last_tab:?} is left of viewport {viewport:?}, offset {:?}",
            scroll_handle.offset()
        );
        assert!(
            last_tab.right() <= viewport.right(),
            "last tab {last_tab:?} is right of viewport {viewport:?}, offset {:?}",
            scroll_handle.offset()
        );
        assert_eq!(scroll_handle.children_count(), 6);
    }

    #[gpui::test]
    fn scrolling_to_a_new_tab_preserves_the_explicit_target(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let scroll_handle = ScrollHandle::new();
        let (view, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| DynamicScrollHarness {
                scroll_handle,
                menu: true,
                size: Size::default(),
                tabs: 4,
                selected_index: 3,
            }
        });

        draw(cx);
        draw(cx);

        view.update(cx, |view, cx| {
            view.tabs = 5;
            view.selected_index = 4;
            view.scroll_handle.scroll_to_item(4);
            cx.notify();
        });
        draw(cx);

        let viewport = scroll_handle.bounds();
        let last_tab = cx.debug_bounds("dynamic-tab-4").unwrap();
        assert!(last_tab.left() >= viewport.left());
        assert!(last_tab.right() <= viewport.right());
        assert_eq!(scroll_handle.children_count(), 6);
    }

    #[gpui::test]
    fn scrolling_to_a_new_tab_preserves_bar_padding(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        for (size, padding) in [
            (Size::XSmall, px(2.)),
            (Size::Small, px(3.)),
            (Size::Medium, px(4.)),
            (Size::Large, px(4.)),
        ] {
            let scroll_handle = ScrollHandle::new();
            let (view, cx) = cx.add_window_view({
                let scroll_handle = scroll_handle.clone();
                move |_, _| DynamicScrollHarness {
                    scroll_handle,
                    menu: false,
                    size,
                    tabs: 4,
                    selected_index: 0,
                }
            });
            draw(cx);
            draw(cx);
            view.update(cx, |view, cx| {
                view.tabs = 5;
                view.scroll_handle.scroll_to_item(4);
                cx.notify();
            });
            draw(cx);
            draw(cx);
            let bar = cx.debug_bounds("dynamic-bar").unwrap();
            let last_tab = cx.debug_bounds("dynamic-tab-4").unwrap();
            assert_eq!(
                bar.right() - last_tab.right(),
                padding,
                "right padding for {size:?}"
            );
            scroll_handle.scroll_to_item(0);
            draw(cx);
            draw(cx);
            let first_tab = cx.debug_bounds("dynamic-tab-0").unwrap();
            assert_eq!(
                first_tab.left() - bar.left(),
                padding,
                "left padding for {size:?}"
            );
            assert_eq!(scroll_handle.children_count(), 5);
        }
    }

    #[gpui::test]
    fn closing_an_unselected_trailing_tab_preserves_manual_scrolling(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let scroll_handle = ScrollHandle::new();
        let (view, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| ManualScrollHarness {
                scroll_handle,
                tabs: 6,
                selected_index: 0,
                label: "old",
                top: px(0.),
            }
        });

        draw(cx);
        scroll_handle.set_offset(gpui::point(px(-100.), px(0.)));
        draw(cx);
        assert_eq!(scroll_handle.offset().x, px(-100.));

        view.update(cx, |view, cx| {
            view.tabs = 5;
            cx.notify();
        });
        draw(cx);

        assert_eq!(scroll_handle.offset().x, px(-100.));
    }

    #[gpui::test]
    fn changing_selection_does_not_move_manual_scrolling(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let scroll_handle = ScrollHandle::new();
        let (view, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| ManualScrollHarness {
                scroll_handle,
                tabs: 6,
                selected_index: 0,
                label: "old",
                top: px(0.),
            }
        });

        draw(cx);
        scroll_handle.set_offset(gpui::point(px(-100.), px(0.)));
        draw(cx);

        view.update(cx, |view, cx| {
            view.selected_index = 5;
            cx.notify();
        });
        draw(cx);

        assert_eq!(scroll_handle.offset().x, px(-100.));
    }

    #[gpui::test]
    fn changing_tab_labels_does_not_move_manual_scrolling(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let scroll_handle = ScrollHandle::new();
        let (view, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| ManualScrollHarness {
                scroll_handle,
                tabs: 6,
                selected_index: 0,
                label: "old",
                top: px(0.),
            }
        });

        draw(cx);
        scroll_handle.set_offset(gpui::point(px(-100.), px(0.)));
        draw(cx);

        view.update(cx, |view, cx| {
            view.label = "new";
            cx.notify();
        });
        draw(cx);

        assert_eq!(scroll_handle.offset().x, px(-100.));
    }

    #[gpui::test]
    fn moving_the_tab_bar_preserves_manual_scrolling(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let scroll_handle = ScrollHandle::new();
        let (view, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| ManualScrollHarness {
                scroll_handle,
                tabs: 6,
                selected_index: 0,
                label: "old",
                top: px(0.),
            }
        });

        draw(cx);
        scroll_handle.set_offset(gpui::point(px(-100.), px(0.)));
        draw(cx);
        assert_eq!(scroll_handle.offset().x, px(-100.));
        let viewport_size = scroll_handle.bounds().size;

        view.update(cx, |view, cx| {
            view.top = px(20.);
            cx.notify();
        });
        draw(cx);

        assert_eq!(scroll_handle.bounds().size, viewport_size);
        assert_eq!(scroll_handle.offset().x, px(-100.));
    }

    struct FlexHarness {
        variant: TabVariant,
    }

    impl Render for FlexHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(200.))
                .debug_selector(|| "flex-bar".into())
                .child(
                    TabBar::new("flex-tabs")
                        .w_full()
                        .with_variant(self.variant)
                        .selected_index(0)
                        .child(
                            Tab::new()
                                .flex_1()
                                .label("A")
                                .debug_selector(|| "flex-tab-0".into()),
                        )
                        .child(
                            Tab::new()
                                .flex_1()
                                .label("B")
                                .debug_selector(|| "flex-tab-1".into()),
                        ),
                )
        }
    }

    #[gpui::test]
    fn flex_tabs_share_the_available_width(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        for variant in [
            TabVariant::Tab,
            TabVariant::Outline,
            TabVariant::Segmented,
            TabVariant::Pill,
            TabVariant::Underline,
        ] {
            let (_, cx) = cx.add_window_view(move |_, _| FlexHarness { variant });
            draw(cx);
            draw(cx);

            let bar = cx.debug_bounds("flex-bar").unwrap();
            let first = cx.debug_bounds("flex-tab-0").unwrap();
            let second = cx.debug_bounds("flex-tab-1").unwrap();
            assert_eq!(first.size.width, second.size.width, "{variant:?}");
            // Only the bar's own padding may remain on either side.
            assert_eq!(
                first.left() - bar.left(),
                bar.right() - second.right(),
                "{variant:?}"
            );
            assert!(
                bar.right() - second.right() <= px(4.),
                "{variant:?}: tabs end at {:?} but the bar ends at {:?}",
                second.right(),
                bar.right()
            );
        }
    }

    struct CappedFolderHarness;

    impl Render for CappedFolderHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(600.)).child(
                TabBar::new("capped-tabs")
                    .folder()
                    .max_width(px(120.))
                    .child(
                        Tab::new()
                            .flex_1()
                            .label("A")
                            .debug_selector(|| "capped-tab".into()),
                    )
                    .child(Tab::new().label("B")),
            )
        }
    }

    /// The bar paints a folder tab's fill, in the item it lays the tab out in.
    /// That item can be larger than the tab, and the fill is still the tab's.
    #[gpui::test]
    fn a_folder_fill_is_as_wide_as_its_tab(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let (_, cx) = cx.add_window_view(|_, _| CappedFolderHarness);
        draw(cx);
        let tab = cx.debug_bounds("capped-tab").unwrap();
        assert_eq!(tab.size.width, px(120.));

        cx.simulate_mouse_move(tab.center(), None, gpui::Modifiers::default());
        draw(cx);
        let (scale, quads) = cx.update(|window, cx| {
            let bg: Background = cx.theme().tokens.secondary.into();
            let mut quads = window.painted_quads();
            quads.retain(|quad| quad.background == bg);
            (window.scale_factor(), quads)
        });
        let tab = tab.scale(scale);
        assert!(
            quads.iter().any(|quad| quad.bounds.left() == tab.left()
                && quad.bounds.right() == tab.right()
                && quad.bounds.top() == tab.top()),
            "no fill over {tab:?}: {quads:?}"
        );
    }

    struct ClickRevealHarness {
        group_handler: bool,
        scroll_handle: Option<ScrollHandle>,
    }

    impl Render for ClickRevealHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // Neither callback notifies.
            div()
                .w(px(100.))
                .debug_selector(|| "click-bar".into())
                .child(
                    TabBar::new("click-reveal-tabs")
                        .w_full()
                        .when_some(self.scroll_handle.as_ref(), |tabs, handle| {
                            tabs.track_scroll(handle)
                        })
                        .children((0..5).map(|ix| {
                            Tab::new()
                                .w(px(60.))
                                .label(format!("Tab {ix}"))
                                .debug_selector(move || format!("click-tab-{ix}"))
                                .on_click(|_, _, _| {})
                        }))
                        .when(self.group_handler, |tabs| tabs.on_click(|_, _, _| {})),
                )
        }
    }

    fn click_reveal_harness(
        cx: &mut TestAppContext,
        group_handler: bool,
        scroll_handle: Option<ScrollHandle>,
        reduce_motion: bool,
    ) -> &mut gpui::VisualTestContext {
        cx.update(|cx| {
            crate::theme::init(cx);
            cx.set_reduce_motion(reduce_motion);
        });
        let (_, cx) = cx.add_window_view(move |_, _| ClickRevealHarness {
            group_handler,
            scroll_handle,
        });
        draw(cx);
        cx
    }

    fn next_frame(cx: &mut gpui::VisualTestContext) {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        draw(cx);
    }

    #[gpui::test]
    fn clicking_a_clipped_tab_reveals_it_and_part_of_the_next(cx: &mut TestAppContext) {
        for group_handler in [false, true] {
            let cx = click_reveal_harness(cx, group_handler, None, true);
            let bar = cx.debug_bounds("click-bar").unwrap();
            let tab = cx.debug_bounds("click-tab-1").unwrap();
            assert!(tab.right() > bar.right(), "tab 1 starts clipped");

            cx.simulate_click(tab.center(), Modifiers::default());
            draw(cx);

            let tab = cx.debug_bounds("click-tab-1").unwrap();
            let next = cx.debug_bounds("click-tab-2").unwrap();
            assert!(tab.left() >= bar.left() && tab.right() <= bar.right());
            assert_eq!(bar.right() - next.left(), px(32.), "group: {group_handler}");
        }
    }

    #[gpui::test]
    fn clicking_the_last_tab_reveals_the_end_of_the_bar(cx: &mut TestAppContext) {
        let scroll_handle = ScrollHandle::new();
        let cx = click_reveal_harness(cx, true, Some(scroll_handle.clone()), true);
        scroll_handle.set_offset(gpui::point(px(-160.), px(0.)));
        draw(cx);

        let tab = cx.debug_bounds("click-tab-4").unwrap();
        cx.simulate_click(
            tab.origin + gpui::point(px(10.), px(10.)),
            Modifiers::default(),
        );
        draw(cx);

        assert_eq!(scroll_handle.offset().x, -scroll_handle.max_offset().x);
    }

    #[gpui::test]
    fn reveal_animates_and_yields_to_manual_scrolling(cx: &mut TestAppContext) {
        let scroll_handle = ScrollHandle::new();
        let cx = click_reveal_harness(cx, true, Some(scroll_handle.clone()), false);

        let tab = cx.debug_bounds("click-tab-1").unwrap();
        cx.simulate_click(tab.center(), Modifiers::default());
        draw(cx);
        next_frame(cx);
        let moving = scroll_handle.offset().x;
        assert!(
            moving < px(0.) && moving > px(-52.),
            "mid-flight at {moving:?}"
        );

        // The user scrolls while the reveal is still travelling.
        wheel(
            cx,
            scroll_handle.bounds().center(),
            gpui::ScrollDelta::Lines(point(0., 1.)),
            gpui::TouchPhase::Moved,
        );
        let manual = scroll_handle.offset().x;
        assert!(manual > moving);
        let after_wheel = cx.debug_bounds("click-tab-1").unwrap();
        for _ in 0..30 {
            next_frame(cx);
        }
        assert_eq!(scroll_handle.offset().x, manual);
        assert_eq!(cx.debug_bounds("click-tab-1").unwrap(), after_wheel);

        // A new click travels all the way.
        cx.simulate_click(
            tab.center() - gpui::point(px(10.), px(0.)),
            Modifiers::default(),
        );
        for _ in 0..60 {
            next_frame(cx);
        }
        assert_eq!(scroll_handle.offset().x, px(-52.));
    }

    struct WheelHarness {
        scroll_handle: Option<ScrollHandle>,
        variant: TabVariant,
    }

    fn wheel_tabs(handle: Option<&ScrollHandle>, variant: TabVariant, tabs: usize) -> TabBar {
        TabBar::new("wheel-tabs")
            .w_full()
            .with_variant(variant)
            .when_some(handle, |tabs, handle| tabs.track_scroll(handle))
            .children((0..tabs).map(|ix| {
                Tab::new()
                    .w(px(60.))
                    .label(format!("Tab {ix}"))
                    .debug_selector(move || format!("wheel-tab-{ix}"))
            }))
    }

    impl Render for WheelHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(160.))
                .debug_selector(|| "wheel-bar".into())
                .child(wheel_tabs(self.scroll_handle.as_ref(), self.variant, 6))
        }
    }

    fn wheel(
        cx: &mut gpui::VisualTestContext,
        position: gpui::Point<Pixels>,
        delta: gpui::ScrollDelta,
        touch_phase: gpui::TouchPhase,
    ) {
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta,
            touch_phase,
            ..Default::default()
        });
        draw(cx);
    }

    #[gpui::test]
    fn vertical_mouse_wheel_scrolls_each_variant_with_and_without_a_tracked_handle(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::theme::init);
        for variant in [
            TabVariant::Tab,
            TabVariant::Outline,
            TabVariant::Segmented,
            TabVariant::Pill,
            TabVariant::Underline,
            TabVariant::Folder,
        ] {
            for tracked in [false, true] {
                let scroll_handle = tracked.then(ScrollHandle::new);
                let (_, cx) = cx.add_window_view({
                    let scroll_handle = scroll_handle.clone();
                    move |_, _| WheelHarness {
                        scroll_handle,
                        variant,
                    }
                });
                draw(cx);
                draw(cx);
                let bar = cx.debug_bounds("wheel-bar").unwrap();
                let first_before = cx.debug_bounds("wheel-tab-0").unwrap();
                let last_before = cx.debug_bounds("wheel-tab-5").unwrap();
                assert!(
                    last_before.left() > bar.right(),
                    "{variant:?}, tracked: {tracked}"
                );

                wheel(
                    cx,
                    first_before.center(),
                    gpui::ScrollDelta::Lines(point(0., -100.)),
                    gpui::TouchPhase::Moved,
                );
                let first_after = cx.debug_bounds("wheel-tab-0").unwrap();
                let last_after = cx.debug_bounds("wheel-tab-5").unwrap();
                assert!(
                    first_after.left() < first_before.left(),
                    "{variant:?}, tracked: {tracked}, bar {bar:?}, first {first_before:?}, after {first_after:?}"
                );
                assert!(last_after.left() >= bar.left() && last_after.right() <= bar.right());
                if let Some(handle) = &scroll_handle {
                    assert_eq!(handle.offset().x, -handle.max_offset().x);
                    assert_eq!(handle.offset().y, px(0.));
                }

                wheel(
                    cx,
                    first_before.center(),
                    gpui::ScrollDelta::Lines(point(0., 100.)),
                    gpui::TouchPhase::Moved,
                );
                assert_eq!(cx.debug_bounds("wheel-tab-0").unwrap(), first_before);
                if let Some(handle) = &scroll_handle {
                    assert_eq!(handle.offset(), point(px(0.), px(0.)));
                }
            }
        }
    }

    #[derive(Clone)]
    enum WheelParent {
        Div(ScrollHandle),
        List(gpui::ListState),
        Scrollable,
    }

    impl WheelParent {
        fn offset(&self) -> Option<(usize, Pixels)> {
            match self {
                Self::Div(handle) => Some((0, -handle.offset().y)),
                Self::List(state) => {
                    let offset = state.logical_scroll_top();
                    Some((offset.item_ix, offset.offset_in_item))
                }
                // Component Scrollable keeps its viewport handle private. Its
                // actual movement is checked through the tab's rendered Y bound.
                Self::Scrollable => None,
            }
        }
    }

    struct NestedWheelHarness {
        parent: WheelParent,
        scroll_handle: ScrollHandle,
        tabs: usize,
    }

    impl Render for NestedWheelHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            match &self.parent {
                WheelParent::Div(parent) => crate::v_flex()
                    .id("wheel-parent")
                    .w(px(160.))
                    .h(px(100.))
                    .overflow_y_scroll()
                    .lock_scroll_axis()
                    .track_scroll(parent)
                    .child(div().w_full().h(px(60.)).flex_shrink_0().child(wheel_tabs(
                        Some(&self.scroll_handle),
                        TabVariant::Tab,
                        self.tabs,
                    )))
                    .child(div().h(px(400.)).flex_shrink_0())
                    .into_any_element(),
                WheelParent::Scrollable => crate::v_flex()
                    .w(px(160.))
                    .h(px(100.))
                    .child(div().w_full().h(px(60.)).flex_shrink_0().child(wheel_tabs(
                        Some(&self.scroll_handle),
                        TabVariant::Tab,
                        self.tabs,
                    )))
                    .child(div().h(px(400.)).flex_shrink_0())
                    .overflow_y_scrollbar()
                    .into_any_element(),
                WheelParent::List(parent) => {
                    let handle = self.scroll_handle.clone();
                    let tabs = self.tabs;
                    div()
                        .w(px(160.))
                        .h(px(100.))
                        .child(
                            gpui::list(parent.clone(), move |ix, _, _| {
                                if ix == 0 {
                                    div()
                                        .w_full()
                                        .h(px(60.))
                                        .child(wheel_tabs(Some(&handle), TabVariant::Tab, tabs))
                                        .into_any_element()
                                } else {
                                    div().w_full().h(px(40.)).into_any_element()
                                }
                            })
                            .w_full()
                            .h_full(),
                        )
                        .into_any_element()
                }
            }
        }
    }

    #[gpui::test]
    fn vertical_mouse_wheel_uses_tabs_before_scrolling_ancestors(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        for parent_kind in 0..3 {
            for (tabs, at_end) in [(6, false), (6, true), (1, false)] {
                let scroll_handle = ScrollHandle::new();
                let parent = match parent_kind {
                    0 => WheelParent::Div(ScrollHandle::new()),
                    1 => WheelParent::List(
                        gpui::ListState::new(10, gpui::ListAlignment::Top, px(0.)).measure_all(),
                    ),
                    _ => WheelParent::Scrollable,
                };
                let (_, cx) = cx.add_window_view({
                    let scroll_handle = scroll_handle.clone();
                    let parent = parent.clone();
                    move |_, _| NestedWheelHarness {
                        parent,
                        scroll_handle,
                        tabs,
                    }
                });
                draw(cx);
                draw(cx);
                if let WheelParent::List(state) = &parent {
                    assert!(state.max_offset_for_scrollbar().y > px(0.));
                }
                if at_end {
                    scroll_handle.set_offset(point(-scroll_handle.max_offset().x, px(0.)));
                    draw(cx);
                }
                let before_x = scroll_handle.offset().x;
                let first_before = cx.debug_bounds("wheel-tab-0").unwrap();
                let position = scroll_handle.bounds().center();
                assert_eq!(parent.offset().unwrap_or_default(), (0, px(0.)));
                wheel(
                    cx,
                    position,
                    gpui::ScrollDelta::Lines(point(0., -1.)),
                    gpui::TouchPhase::Moved,
                );
                let first_after = cx.debug_bounds("wheel-tab-0").unwrap();
                if tabs > 1 && !at_end {
                    assert!(scroll_handle.offset().x < before_x);
                    assert!(first_after.left() < first_before.left());
                    assert_eq!(parent.offset().unwrap_or_default(), (0, px(0.)));
                    assert_eq!(first_after.top(), first_before.top());
                } else {
                    assert_eq!(scroll_handle.offset().x, before_x);
                    if let Some(offset) = parent.offset() {
                        assert_ne!(
                            offset,
                            (0, px(0.)),
                            "parent {parent_kind}, tabs {tabs}, at_end {at_end}, before_x {before_x:?}, first_before {first_before:?}, after {first_after:?}"
                        );
                    }
                    assert!(first_after.top() < first_before.top());
                }
            }
        }
    }

    struct WheelLineHeightHarness {
        scroll_handle: ScrollHandle,
        font_size: Pixels,
        line_height: Pixels,
    }

    impl Render for WheelLineHeightHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // The scroll viewport inherits these values. Tab's own label styling
            // is below that viewport and must not determine its wheel distance.
            div()
                .w(px(160.))
                .h(px(64.))
                .text_size(self.font_size)
                .line_height(self.line_height)
                .child(wheel_tabs(Some(&self.scroll_handle), TabVariant::Tab, 6))
        }
    }

    #[gpui::test]
    fn vertical_mouse_wheel_uses_the_scroll_viewports_inherited_line_height(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::theme::init);
        for (font_size, line_height) in [(px(12.), px(18.)), (px(24.), px(48.))] {
            let scroll_handle = ScrollHandle::new();
            let (_, cx) = cx.add_window_view({
                let scroll_handle = scroll_handle.clone();
                move |_, _| WheelLineHeightHarness {
                    scroll_handle,
                    font_size,
                    line_height,
                }
            });
            draw(cx);
            draw(cx);
            let first_before = cx.debug_bounds("wheel-tab-0").unwrap();
            assert!(scroll_handle.max_offset().x > line_height);
            assert_eq!(scroll_handle.offset(), point(px(0.), px(0.)));

            // Use actual tab geometry: a wrapping div can have zero auto height
            // while its overflowing children still paint and accept input.
            let position = first_before.center();
            wheel(
                cx,
                position,
                gpui::ScrollDelta::Lines(point(0., -1.)),
                gpui::TouchPhase::Moved,
            );
            assert_eq!(
                scroll_handle.offset(),
                point(-line_height, px(0.)),
                "font {font_size:?}, line height {line_height:?}"
            );
            let first_after = cx.debug_bounds("wheel-tab-0").unwrap();
            assert_eq!(first_after.left() - first_before.left(), -line_height);
            assert_eq!(first_after.top(), first_before.top());

            wheel(
                cx,
                position,
                gpui::ScrollDelta::Lines(point(0., 1.)),
                gpui::TouchPhase::Moved,
            );
            assert_eq!(scroll_handle.offset(), point(px(0.), px(0.)));
            assert_eq!(cx.debug_bounds("wheel-tab-0").unwrap(), first_before);
        }
    }

    struct WheelHitboxHarness {
        scroll_handle: ScrollHandle,
        occluded: bool,
    }

    impl Render for WheelHitboxHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .w(px(240.))
                .h(px(64.))
                .child(
                    wheel_tabs(Some(&self.scroll_handle), TabVariant::Tab, 6)
                        .prefix(
                            div()
                                .w(px(40.))
                                .h(px(32.))
                                .debug_selector(|| "wheel-prefix".into())
                                .child("P"),
                        )
                        .suffix(
                            div()
                                .w(px(40.))
                                .h(px(32.))
                                .debug_selector(|| "wheel-suffix".into())
                                .child("S"),
                        ),
                )
                .when(self.occluded, |this| {
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .occlude()
                            .debug_selector(|| "wheel-occluder".into()),
                    )
                })
        }
    }

    #[gpui::test]
    fn vertical_mouse_wheel_respects_the_viewport_and_occluding_surfaces(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let scroll_handle = ScrollHandle::new();
        let (view, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| WheelHitboxHarness {
                scroll_handle,
                occluded: false,
            }
        });
        draw(cx);
        draw(cx);
        let first_before = cx.debug_bounds("wheel-tab-0").unwrap();
        assert!(scroll_handle.max_offset().x > px(0.));
        assert_eq!(scroll_handle.offset(), point(px(0.), px(0.)));

        for selector in ["wheel-prefix", "wheel-suffix"] {
            let position = cx.debug_bounds(selector).unwrap().center();
            assert!(!scroll_handle.bounds().contains(&position));
            wheel(
                cx,
                position,
                gpui::ScrollDelta::Lines(point(0., -1.)),
                gpui::TouchPhase::Moved,
            );
            assert_eq!(scroll_handle.offset(), point(px(0.), px(0.)));
            assert_eq!(cx.debug_bounds("wheel-tab-0").unwrap(), first_before);
        }

        view.update(cx, |view, cx| {
            view.occluded = true;
            cx.notify();
        });
        draw(cx);
        let position = scroll_handle.bounds().center();
        let occluder = cx.debug_bounds("wheel-occluder").unwrap();
        assert!(occluder.size.width > px(0.) && occluder.size.height > px(0.));
        assert!(occluder.contains(&position));
        wheel(
            cx,
            position,
            gpui::ScrollDelta::Lines(point(0., -1.)),
            gpui::TouchPhase::Moved,
        );
        assert_eq!(scroll_handle.offset(), point(px(0.), px(0.)));
        assert_eq!(cx.debug_bounds("wheel-tab-0").unwrap(), first_before);

        view.update(cx, |view, cx| {
            view.occluded = false;
            cx.notify();
        });
        draw(cx);
        wheel(
            cx,
            position,
            gpui::ScrollDelta::Lines(point(0., -1.)),
            gpui::TouchPhase::Moved,
        );
        assert!(scroll_handle.offset().x < px(0.));
        let first_after = cx.debug_bounds("wheel-tab-0").unwrap();
        assert!(first_after.left() < first_before.left());
        assert_eq!(first_after.top(), first_before.top());
    }

    /// A bar of two underlined tabs, the first selected, in a box `width`
    /// wide, which the view shows once `shown`.
    struct LateBar {
        shown: bool,
        width: Pixels,
    }

    impl Render for LateBar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(self.width)
                .overflow_hidden()
                .when(self.shown, |this| {
                    this.child(
                        TabBar::new("late-tabs")
                            .underline()
                            .selected_index(0)
                            .child(Tab::new().label("First"))
                            .child(Tab::new().label("Second")),
                    )
                })
        }
    }

    /// Shows a bar in a window drawn before, as a view shows one once its
    /// data came, and draws the bar's first frame.
    fn show_late_bar(cx: &mut TestAppContext, width: Pixels) -> &mut gpui::VisualTestContext {
        cx.update(crate::theme::init);
        let (view, cx) = cx.add_window_view(move |_, _| LateBar {
            shown: false,
            width,
        });
        draw(cx);
        view.update(cx, |bar, cx| {
            bar.shown = true;
            cx.notify();
        });
        draw(cx);
        cx
    }

    #[gpui::test]
    fn a_tab_bar_exposes_the_logical_tab_positions(cx: &mut TestAppContext) {
        let cx = show_late_bar(cx, px(300.));
        cx.simulate_accessibility_activation();
        draw(cx);
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .unwrap();
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let nodes = tree["nodes"].as_object().unwrap();
        let aria = |role: &'static str| {
            nodes
                .values()
                .map(|node| &node["aria"])
                .filter(move |node| node["role"] == role)
        };
        assert_eq!(aria("TabList").next().unwrap()["size_of_set"], 2);
        let tab = |label: &str| aria("Tab").find(|tab| tab["label"] == label).unwrap();
        assert_eq!(tab("First")["position_in_set"], 0);
        assert_eq!(tab("Second")["position_in_set"], 1);
    }

    /// The underline indicators the frame drawn last painted.
    fn painted_indicators(cx: &mut gpui::VisualTestContext) -> Vec<Bounds<Pixels>> {
        cx.update(|window, cx| {
            let primary: Background = cx.theme().tokens.primary.into();
            let scale_factor = window.scale_factor();
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.background == primary)
                .map(|quad| quad.bounds.map(|value| px(value.0 / scale_factor)))
                .filter(|bounds| bounds.size.height == px(2.))
                .collect()
        })
    }

    /// The frame after a bar's first, which measured its tabs, draws the
    /// indicator under the selected tab, though nothing the view holding
    /// the bar renders from changed. Then the bar asks for no more frames.
    #[gpui::test]
    fn a_bar_shown_later_draws_its_indicator_on_the_next_frame(cx: &mut TestAppContext) {
        let cx = show_late_bar(cx, px(300.));
        next_frame(cx);
        let indicators = painted_indicators(cx);
        assert_eq!(indicators.len(), 1, "{indicators:?}");
        assert!(indicators[0].size.width > px(0.), "{indicators:?}");
        assert!(indicators[0].right() <= px(150.), "{indicators:?}");
        assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);
    }

    /// A bar squeezed to no width asks for no frames to place its indicator.
    #[gpui::test]
    fn a_bar_with_no_width_asks_for_no_frames(cx: &mut TestAppContext) {
        let cx = show_late_bar(cx, px(0.));
        next_frame(cx);
        assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);
    }

    struct ContextMenuHarness {
        closed: Rc<RefCell<Vec<usize>>>,
    }

    impl Render for ContextMenuHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let closed = self.closed.clone();
            div().size_full().child(
                TabBar::new("context-tabs")
                    .children(["First", "Second", "Third"].map(|label| {
                        Tab::new()
                            .debug_selector(move || format!("{label}-tab"))
                            .label(label)
                    }))
                    .context_menu(move |ix, menu, _, _| {
                        let closed = closed.clone();
                        menu.item(
                            PopupMenuItem::new("Close")
                                .on_click(move |_, _, _| closed.borrow_mut().push(ix)),
                        )
                    }),
            )
        }
    }

    /// Right-clicking a tab opens the bar's menu built for that tab, and
    /// its item acts on that tab alone.
    #[gpui::test]
    fn a_right_clicked_tab_opens_the_menu_built_for_it(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let closed = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let closed = closed.clone();
            move |_, _| ContextMenuHarness { closed }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let press = cx.debug_bounds("Second-tab").unwrap().center();
        cx.simulate_mouse_down(press, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(press, MouseButton::Right, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let item = point(press.x + px(30.), press.y + px(17.));
        cx.simulate_mouse_move(item, None, Default::default());
        cx.simulate_click(item, Default::default());
        cx.run_until_parked();
        assert_eq!(*closed.borrow(), [1]);
    }

    /// The builder reads back, and the drop index resolution places the
    /// moved tab by the half of the target the pointer dropped on: before
    /// lands on the target's index, after lands past it, which keeps the end
    /// of the bar reachable.
    #[test]
    fn on_reorder_defaults_and_drop_index() {
        let plain = TabBar::new("t");
        assert!(plain.on_reorder.is_none());

        let bar = TabBar::new("t").on_reorder(|_, _, _, _| {});
        assert!(bar.on_reorder.is_some());

        // `to` counts after the move removes the tab from `from`.
        assert_eq!(TabBar::reorder_to(0, 2, false), 1);
        assert_eq!(TabBar::reorder_to(2, 0, false), 0);
        assert_eq!(TabBar::reorder_to(1, 2, false), 1);
        assert_eq!(TabBar::reorder_to(2, 1, false), 1);
        // Dropping past the target lands one slot later, so the last
        // position of the bar is reachable.
        assert_eq!(TabBar::reorder_to(0, 2, true), 2);
        assert_eq!(TabBar::reorder_to(1, 0, true), 1);
        assert_eq!(TabBar::reorder_to(3, 0, true), 1);
        assert_eq!(TabBar::reorder_to(1, 2, true), 2);
        // Dropping on a tab itself never moves it.
        assert_eq!(TabBar::reorder_to(1, 1, false), 1);
        assert_eq!(TabBar::reorder_to(1, 1, true), 1);
        assert_eq!(TabBar::reorder_to(3, 3, false), 3);
        assert_eq!(TabBar::reorder_to(3, 3, true), 3);
        assert_eq!(TabBar::reorder_to(0, 0, false), 0);
    }

    /// The drop side follows the pointer's half of the target, mirrored in a
    /// right-to-left strip where the left half is the past side.
    #[test]
    fn drop_side_resolves_before_or_after_the_target() {
        let bounds = Bounds {
            origin: point(px(100.), px(0.)),
            size: gpui::Size::new(px(60.), px(32.)),
        };
        let left = px(110.);
        let right = px(150.);
        let middle = px(130.);

        assert!(!TabBar::drops_after(left, bounds, false));
        assert!(TabBar::drops_after(right, bounds, false));
        // The exact middle counts as the left half: before here, and
        // mirrored into the after side in a right-to-left strip.
        assert!(!TabBar::drops_after(middle, bounds, false));

        assert!(TabBar::drops_after(left, bounds, true));
        assert!(!TabBar::drops_after(right, bounds, true));
        assert!(TabBar::drops_after(middle, bounds, true));
    }

    struct DragHarness {
        calls: Rc<RefCell<Vec<(usize, usize)>>>,
    }

    impl Render for DragHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let calls = self.calls.clone();
            TabBar::new("drag-tabs")
                .w(px(360.))
                .on_reorder(move |from, to, _, _| calls.borrow_mut().push((from, to)))
                .children(["First", "Second", "Third"].map(|label| {
                    Tab::new()
                        .debug_selector(move || format!("{label}-tab"))
                        .prefix(div().size_4())
                        .label(label)
                        .suffix(div().size_4())
                }))
        }
    }

    fn drag_harness(
        cx: &mut TestAppContext,
    ) -> (
        &mut gpui::VisualTestContext,
        Rc<RefCell<Vec<(usize, usize)>>>,
    ) {
        cx.update(crate::theme::init);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let calls = calls.clone();
            move |_, _| DragHarness { calls }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, calls)
    }

    fn drag_the_first_tab_to(
        cx: &mut gpui::VisualTestContext,
        from: gpui::Point<Pixels>,
        at: gpui::Point<Pixels>,
    ) {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(from.x + px(10.), from.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    /// A drop resolves the half of the target the pointer let go on, and a
    /// move repeated over the same spot never flips the resolved side: the
    /// two drops below bracket the target's center from both halves, the
    /// second revisiting one exact position.
    #[gpui::test]
    fn a_drop_lands_on_the_half_the_pointer_released_over(cx: &mut TestAppContext) {
        let (cx, calls) = drag_harness(cx);
        let first = cx.debug_bounds("First-tab").unwrap().center();
        let third = cx.debug_bounds("Third-tab").unwrap();
        let before_half = point(third.center().x - px(10.), third.center().y);
        let after_half = point(third.center().x + px(10.), third.center().y);

        drag_the_first_tab_to(cx, first, after_half);
        drag_the_first_tab_to(cx, first, before_half);

        assert_eq!(*calls.borrow(), [(0, 2), (0, 1)]);
    }

    /// The preview of a dragged tab is as wide as its label needs, up to its
    /// maximum.
    #[gpui::test]
    fn the_drag_preview_fits_its_label(cx: &mut TestAppContext) {
        struct OneTab(&'static str);

        impl Render for OneTab {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                TabBar::new("one-tab")
                    .on_reorder(|_, _, _, _| {})
                    .child(Tab::new().debug_selector(|| "tab".into()).label(self.0))
            }
        }

        cx.update(crate::theme::init);
        let [short, long, endless] = [
            "Todo",
            "Quarterly budget overview",
            "A label that is far longer than any drag preview should ever be allowed to grow",
        ]
        .map(|label| {
            let (_, cx) = cx.add_window_view(|_, _| OneTab(label));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let from = cx.debug_bounds("tab").unwrap().center();
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(
                from + point(px(20.), px(40.)),
                MouseButton::Left,
                Modifiers::none(),
            );
            cx.update(|window, cx| crate::test_redraw(window, cx));
            let preview = cx
                .debug_bounds("tab-bar-drag-preview")
                .expect("a dragged tab draws its preview");
            cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
            preview.size.width
        });
        assert!(short < long, "{short} {long}");
        assert!(long < endless, "{long} {endless}");
        assert_eq!(endless, px(256.));
    }

    /// A tab keeps the hover group its caller gave it, which may show a close
    /// button only on the tab under the pointer.
    #[gpui::test]
    fn a_reorderable_tab_keeps_the_group_of_its_caller(cx: &mut TestAppContext) {
        struct Closable;

        impl Render for Closable {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let close = div()
                    .size_4()
                    .invisible()
                    .group_hover("closable", |this| this.visible())
                    .bg(gpui::red());
                TabBar::new("closable-tabs")
                    .on_reorder(|_, _, _, _| {})
                    .child(
                        Tab::new()
                            .debug_selector(|| "tab".into())
                            .group("closable")
                            .label("First")
                            .suffix(close),
                    )
            }
        }

        cx.update(crate::theme::init);
        let (_, cx) = cx.add_window_view(|_, _| Closable);
        let shows_close = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let red: gpui::Background = gpui::red().into();
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background == red)
            })
        };
        assert!(!shows_close(cx));

        let tab = cx.debug_bounds("tab").unwrap().center();
        cx.simulate_mouse_move(tab, None, Modifiers::none());

        assert!(shows_close(cx));
    }

    /// The line that marks where a drop lands follows the pointer from one
    /// side of a tab to the other, and goes when the drag ends.
    #[gpui::test]
    fn a_drag_marks_the_side_a_drop_lands_on(cx: &mut TestAppContext) {
        let (cx, _) = drag_harness(cx);
        let first = cx.debug_bounds("First-tab").unwrap().center();
        let third = cx.debug_bounds("Third-tab").unwrap();
        let y = third.center().y;
        // The middle of each line that is drawn.
        let lines = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let color: gpui::Background = cx.theme().drag_border.into();
                let scale = window.scale_factor();
                window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| quad.background == color)
                    .map(|quad| px(quad.bounds.center().x.0 / scale))
                    .collect::<Vec<_>>()
            })
        };

        cx.simulate_mouse_down(first, MouseButton::Left, Modifiers::none());
        for (x, edge) in [
            (third.right() - px(10.), third.right()),
            (third.left() + px(10.), third.left()),
        ] {
            cx.simulate_mouse_move(point(x, y), MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(point(x, y), MouseButton::Left, Modifiers::none());
            let lines = lines(cx);
            assert_eq!(lines.len(), 1, "one line marks the drop");
            assert!(
                (lines[0] - edge).abs() < px(3.),
                "{:?} at {edge:?}",
                lines[0]
            );
        }

        cx.simulate_mouse_up(point(third.left(), y), MouseButton::Left, Modifiers::none());
        assert_eq!(lines(cx), []);
    }

    /// A right-to-left strip mirrors the halves: the target's right edge is
    /// the before side, its left edge the past side.
    #[gpui::test]
    fn an_rtl_bar_mirrors_the_drop_halves(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::theme::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
        });
        let (cx, calls) = drag_harness(cx);
        let first = cx.debug_bounds("First-tab").unwrap().center();
        let third = cx.debug_bounds("Third-tab").unwrap();
        let before_half = point(third.center().x + px(10.), third.center().y);
        let after_half = point(third.center().x - px(10.), third.center().y);

        drag_the_first_tab_to(cx, first, before_half);
        drag_the_first_tab_to(cx, first, after_half);

        assert_eq!(*calls.borrow(), [(0, 1), (0, 2)]);
    }

    /// The index a drag carries counts in the bar it started from, so a tab
    /// let go over another bar moves nothing in either.
    #[gpui::test]
    fn a_tab_dropped_on_another_bar_reorders_nothing(cx: &mut TestAppContext) {
        struct TwoBars {
            calls: Rc<RefCell<Vec<(&'static str, usize, usize)>>>,
        }

        impl Render for TwoBars {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().children(["Upper", "Lower"].map(|bar| {
                    let calls = self.calls.clone();
                    TabBar::new(bar)
                        .w(px(360.))
                        .on_reorder(move |from, to, _, _| calls.borrow_mut().push((bar, from, to)))
                        .children(["First", "Second"].map(|label| {
                            Tab::new()
                                .debug_selector(move || format!("{bar}-{label}"))
                                .label(label)
                        }))
                }))
            }
        }

        cx.update(crate::theme::init);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let calls = calls.clone();
            move |_, _| TwoBars { calls }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let center = |cx: &mut gpui::VisualTestContext, tab: &'static str| {
            let bounds = cx.debug_bounds(tab).unwrap();
            point(bounds.center().x + px(5.), bounds.center().y)
        };
        let from = center(cx, "Upper-First");

        let at = center(cx, "Lower-Second");
        drag_the_first_tab_to(cx, from, at);
        assert_eq!(*calls.borrow(), []);

        let at = center(cx, "Upper-Second");
        drag_the_first_tab_to(cx, from, at);
        assert_eq!(*calls.borrow(), [("Upper", 0, 1)]);
    }

    /// In a right-to-left bar the tabs are laid out left to right with their
    /// order reversed, so the first tab sits at the right end. The bar must
    /// start showing that end, not the left one, once the tabs overflow.
    #[gpui::test]
    fn a_right_to_left_bar_starts_at_the_first_tab(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::theme::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
        });
        let scroll_handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| DynamicScrollHarness {
                scroll_handle,
                menu: false,
                size: Size::default(),
                tabs: 6,
                selected_index: 0,
            }
        });
        // The first frame lays the strip out; the bar asks for the next one
        // to show the end its first tab sits at.
        draw(cx);
        next_frame(cx);

        assert_eq!(scroll_handle.offset().x, -scroll_handle.max_offset().x);
        let viewport = scroll_handle.bounds();
        let first = cx.debug_bounds("dynamic-tab-0").unwrap();
        assert!(
            first.left() >= viewport.left() && first.right() <= viewport.right(),
            "first tab {first:?} is outside viewport {viewport:?} at offset {:?}",
            scroll_handle.offset()
        );
    }

    struct WideRevealHarness {
        scroll_handle: ScrollHandle,
    }

    impl Render for WideRevealHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(100.))
                .debug_selector(|| "wide-reveal-bar".into())
                .child(
                    TabBar::new("wide-reveal-tabs")
                        .w_full()
                        .track_scroll(&self.scroll_handle)
                        .child(
                            Tab::new()
                                .w(px(150.))
                                .label("Wide")
                                .debug_selector(|| "wide-reveal-tab".into())
                                .on_click(|_, _, _| {}),
                        ),
                )
        }
    }

    /// A tab wider than the bar cannot show both edges. The reveal shows where
    /// the tab starts, so in a right-to-left bar its right edge must end at the
    /// bar's right edge, not its left one.
    #[gpui::test]
    fn a_right_to_left_reveal_shows_a_wide_tabs_start_edge(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::theme::init(cx);
            gpui_base::LayoutDirection::Rtl.set_global(cx);
            cx.set_reduce_motion(true);
        });
        let scroll_handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let scroll_handle = scroll_handle.clone();
            move |_, _| WideRevealHarness { scroll_handle }
        });
        draw(cx);
        draw(cx);

        let bar = cx.debug_bounds("wide-reveal-bar").unwrap();
        let tab = cx.debug_bounds("wide-reveal-tab").unwrap();
        assert!(
            tab.size.width > bar.size.width,
            "the tab must be wider than the bar"
        );

        cx.simulate_click(tab.center(), Modifiers::default());
        draw(cx);

        let tab = cx.debug_bounds("wide-reveal-tab").unwrap();
        assert_eq!(tab.right(), bar.right(), "the tab start edge");
        assert_eq!(scroll_handle.offset().x, -scroll_handle.max_offset().x);
    }

    /// A right-to-left bar whose tabs have the given widths, the one at
    /// `selected` selected. A colored box fills each tab in place of a label.
    struct RtlIndicatorHarness {
        variant: TabVariant,
        widths: Vec<f32>,
        selected: usize,
        menu: bool,
        /// The width of the box the bar, 400 wide, is centered in.
        width: Pixels,
    }

    /// The color of the box in the tab at `ix`.
    fn tab_content_color(ix: usize) -> gpui::Hsla {
        gpui::hsla(ix as f32 / 10., 1., 0.5, 1.)
    }

    impl Render for RtlIndicatorHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.width).flex().justify_center().child(
                div().flex_shrink_0().w(px(400.)).child(
                    TabBar::new("rtl-indicator-tabs")
                        .w_full()
                        .with_variant(self.variant)
                        .menu(self.menu)
                        .selected_index(self.selected)
                        .children(self.widths.iter().enumerate().map(|(ix, width)| {
                            Tab::new()
                                .w(px(*width))
                                .debug_selector(move || format!("rtl-indicator-tab-{ix}"))
                                .child(div().size(px(10.)).bg(tab_content_color(ix)))
                        })),
                ),
            )
        }
    }

    fn rtl_indicator_harness(
        cx: &mut TestAppContext,
        variant: TabVariant,
        widths: [f32; 3],
        selected: usize,
        menu: bool,
    ) -> (Entity<RtlIndicatorHarness>, &mut gpui::VisualTestContext) {
        cx.update(|cx| {
            crate::theme::init(cx);
            LayoutDirection::Rtl.set_global(cx);
        });
        let (view, cx) = cx.add_window_view(move |_, _| RtlIndicatorHarness {
            variant,
            widths: widths.to_vec(),
            selected,
            menu,
            width: px(400.),
        });
        draw(cx);
        settle(cx);
        (view, cx)
    }

    /// Draws until the indicator has stopped.
    fn settle(cx: &mut gpui::VisualTestContext) {
        for _ in 0..120 {
            next_frame(cx);
        }
        assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);
    }

    /// The left edge and width of the underline the frame drawn last painted.
    fn painted_underline(cx: &mut gpui::VisualTestContext) -> (f32, f32) {
        let indicators = painted_indicators(cx);
        assert_eq!(indicators.len(), 1, "{indicators:?}");
        let bounds = indicators[0];
        (bounds.left().as_f32(), bounds.size.width.as_f32())
    }

    fn rtl_indicator_tab(cx: &mut gpui::VisualTestContext, ix: usize) -> (f32, f32) {
        let tab = cx
            .debug_bounds(Box::leak(
                format!("rtl-indicator-tab-{ix}").into_boxed_str(),
            ))
            .unwrap();
        (tab.left().as_f32(), tab.size.width.as_f32())
    }

    #[track_caller]
    fn assert_near(actual: (f32, f32), expected: (f32, f32), context: &str) {
        assert!(
            (actual.0 - expected.0).abs() <= 1. && (actual.1 - expected.1).abs() <= 1.,
            "{context}: the indicator is at {actual:?}, not {expected:?}"
        );
    }

    /// The indicator is painted behind the content of every tab, whichever
    /// one is selected. An underline lies below the content, so its order says
    /// nothing.
    #[gpui::test]
    fn an_rtl_indicator_is_painted_behind_the_tabs(cx: &mut TestAppContext) {
        for variant in [TabVariant::Pill, TabVariant::Segmented] {
            for selected in 0..3 {
                let (_, cx) = rtl_indicator_harness(cx, variant, [60., 80., 100.], selected, false);
                let tab = rtl_indicator_tab(cx, selected);
                cx.update(|window, cx| {
                    let fill: Background = match variant {
                        TabVariant::Segmented => cx.theme().tokens.background.into(),
                        _ => cx.theme().tokens.primary.into(),
                    };
                    let scale = window.scale_factor();
                    // In the order they are painted.
                    let quads = crate::tab::tab::tests::painted_quads(window);
                    let indicator = quads.iter().position(|quad| {
                        quad.background == fill
                            && (quad.bounds.left().0 / scale - tab.0).abs() <= 1.
                            && (quad.bounds.size.width.0 / scale - tab.1).abs() <= 1.
                    });
                    let content = quads
                        .iter()
                        .position(|quad| quad.background == tab_content_color(selected).into());
                    assert!(indicator.is_some(), "{variant:?} {selected}: no indicator");
                    assert!(indicator < content, "{variant:?} {selected}");
                });
            }
        }
    }

    /// Tabs added and removed at the end leave the indicator on its tab in
    /// every frame, whether the others stay in place or move.
    #[gpui::test]
    fn an_rtl_indicator_stays_on_its_tab_as_the_end_changes(cx: &mut TestAppContext) {
        // With room to spare, overflowing, and with the menu at the end.
        for (width, menu) in [(50., false), (130., false), (50., true), (130., true)] {
            for selected in 0..3 {
                let widths = [width, width + 10., width + 20.];
                let (view, cx) =
                    rtl_indicator_harness(cx, TabVariant::Underline, widths, selected, menu);
                for add in [true, false] {
                    view.update(cx, |view, cx| {
                        if add {
                            view.widths.push(width + 30.);
                        } else {
                            view.widths.pop();
                        }
                        cx.notify();
                    });
                    draw(cx);
                    for frame in 0..30 {
                        let tab = rtl_indicator_tab(cx, selected);
                        let context =
                            format!("{width} {menu} {selected}, add {add}, frame {frame}");
                        // A tab pushed out of the bar takes the indicator along.
                        if tab.0 < 400. {
                            assert_near(painted_underline(cx), tab, &context);
                        } else {
                            assert!(painted_indicators(cx).is_empty(), "{context}");
                        }
                        next_frame(cx);
                    }
                }
            }
        }
    }

    /// Selecting another tab slides the indicator there from where it was,
    /// also when tabs are added or removed in the same frame.
    #[gpui::test]
    fn an_rtl_indicator_slides_from_where_it_was(cx: &mut TestAppContext) {
        type Change = fn(&mut RtlIndicatorHarness);
        let changes: [(&str, usize, Change); 5] = [
            ("select toward the end", 0, |view| view.selected = 2),
            ("select toward the start", 2, |view| view.selected = 0),
            ("add a tab and select another", 0, |view| {
                view.widths.push(90.);
                view.selected = 1;
            }),
            ("remove the selected last tab", 2, |view| {
                view.widths.pop();
                view.selected = 1;
            }),
            // The tab selected before stays selected.
            ("remove the first tab", 2, |view| {
                view.widths.remove(0);
                view.selected = 1;
            }),
        ];
        for (name, selected, change) in changes {
            let (view, cx) =
                rtl_indicator_harness(cx, TabVariant::Underline, [50., 60., 80.], selected, false);
            let from = painted_underline(cx);
            assert_near(from, rtl_indicator_tab(cx, selected), name);

            view.update(cx, |view, cx| {
                change(view);
                cx.notify();
            });
            draw(cx);
            assert_near(painted_underline(cx), from, name);

            let to = {
                let selected = view.read_with(cx, |view, _| view.selected);
                rtl_indicator_tab(cx, selected)
            };
            let mut last = from;
            for _ in 0..120 {
                next_frame(cx);
                let next = painted_underline(cx);
                assert!(
                    (next.0 - to.0).abs() <= (last.0 - to.0).abs() + 1.,
                    "{name}: moved from {last:?} to {next:?}, away from {to:?}"
                );
                last = next;
            }
            assert_near(last, to, name);
        }
    }

    /// Changing the direction puts the indicator on its tab at once.
    #[gpui::test]
    fn an_indicator_follows_a_change_of_direction(cx: &mut TestAppContext) {
        for selected in 0..3 {
            let (view, cx) =
                rtl_indicator_harness(cx, TabVariant::Underline, [50., 60., 80.], selected, false);
            for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
                view.update(cx, |_, cx| {
                    direction.set_global(cx);
                    cx.notify();
                });
                draw(cx);
                for frame in 0..30 {
                    next_frame(cx);
                    let tab = rtl_indicator_tab(cx, selected);
                    let context = format!("{selected} {direction:?}, frame {frame}");
                    assert_near(painted_underline(cx), tab, &context);
                }
            }
        }
    }

    /// A bar that starts between two device pixels keeps the indicator on the
    /// pixels of its tab.
    #[gpui::test]
    fn an_rtl_indicator_shares_the_pixels_of_its_tab(cx: &mut TestAppContext) {
        for selected in 0..3 {
            let (view, cx) = rtl_indicator_harness(
                cx,
                TabVariant::Underline,
                [100., 100., 100.],
                selected,
                false,
            );
            view.update(cx, |view, cx| {
                view.width = px(400.5);
                cx.notify();
            });
            settle(cx);
            assert_eq!(painted_underline(cx), rtl_indicator_tab(cx, selected));
        }
    }
}
