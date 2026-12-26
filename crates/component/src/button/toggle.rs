use gpui_base::LogicalStyledExt as _;
use std::{rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, Axis, Corners, Edges, ElementId, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, StyleRefinement, Styled,
    Window, prelude::FluentBuilder as _, relative,
};
use gpui_base::{Toggle as BaseToggle, ToggleGroup as BaseToggleGroup};
use smallvec::{SmallVec, smallvec};

use crate::{
    ActiveTheme, Disableable, Icon, Sizable, Size, StyledExt,
    styled::{
        DISABLED_OPACITY, FocusLine, FocusRingLayer, disabled_on_fill, focus_style_in,
        is_focus_visible,
    },
    tooltip::ComponentTooltip,
};

#[derive(Default, Copy, Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToggleVariant {
    #[default]
    Ghost,
    Outline,
}

pub trait ToggleVariants: Sized {
    /// Set the variant of the toggle.
    fn with_variant(self, variant: ToggleVariant) -> Self;
    /// Set the variant to ghost.
    fn ghost(self) -> Self {
        self.with_variant(ToggleVariant::Ghost)
    }
    /// Set the variant to outline.
    fn outline(self) -> Self {
        self.with_variant(ToggleVariant::Outline)
    }
}

#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    style: StyleRefinement,
    checked: bool,
    size: Size,
    variant: ToggleVariant,
    disabled: bool,
    border_corners: Corners<bool>,
    border_edges: Edges<bool>,
    children: SmallVec<[AnyElement; 1]>,
    on_click: Option<Box<dyn Fn(&bool, &mut Window, &mut App) + 'static>>,
    tooltip: ComponentTooltip,
    /// The text of the first [`label`](Self::label), used as the accessible name.
    label: Option<SharedString>,
    /// Set by a segmented group, which paints the focus ring above the items.
    focus_ring_layer: Option<FocusRingLayer>,
}

impl Toggle {
    /// Create a new Toggle element.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            checked: false,
            size: Size::default(),
            variant: ToggleVariant::default(),
            disabled: false,
            border_corners: Corners {
                top_left: true,
                top_right: true,
                bottom_left: true,
                bottom_right: true,
            },
            border_edges: Edges::all(true),
            children: smallvec![],
            on_click: None,
            tooltip: ComponentTooltip::default(),
            label: None,
            focus_ring_layer: None,
        }
    }

    /// Set tooltip text for the toggle.
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip.text = Some((tooltip.into(), None));
        self
    }

    /// Overrides how long the pointer must rest before the tooltip shows.
    ///
    /// Defaults to [`gpui_base::TooltipDefaults::show_delay`].
    pub fn tooltip_show_delay(mut self, delay: Duration) -> Self {
        self.tooltip.show_delay = Some(delay);
        self
    }

    /// Add a label to the toggle.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        let label: SharedString = label.into();
        if self.label.is_none() {
            self.label = Some(label.clone());
        }
        self.children.push(label.into_any_element());
        self
    }

    /// Add icon to the toggle.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        let icon: Icon = icon.into();
        self.children.push(icon.into());
        self
    }

    /// Set the checked state of the toggle, default: false
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Set the callback to be called when the toggle is clicked.
    ///
    /// The `&bool` parameter represents the new checked state of the toggle.
    pub fn on_click(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    pub(crate) fn border_corners(mut self, corners: impl Into<Corners<bool>>) -> Self {
        self.border_corners = corners.into();
        self
    }

    pub(crate) fn border_edges(mut self, edges: impl Into<Edges<bool>>) -> Self {
        self.border_edges = edges.into();
        self
    }
}

impl ToggleVariants for Toggle {
    fn with_variant(mut self, variant: ToggleVariant) -> Self {
        self.variant = variant;
        self
    }
}

impl ParentElement for Toggle {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Disableable for Toggle {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Sizable for Toggle {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for Toggle {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Toggle {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        let disabled = self.disabled;
        let focus_handle = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focus_visible = is_focus_visible(&focus_handle, window);
        let tooltip_text = self.tooltip.text.as_ref().map(|(text, _)| text.clone());
        // The visible label names the toggle, as it does a Button. An
        // icon-only toggle falls back to its tooltip; with a label, the
        // tooltip describes it instead.
        let (accessibility_label, description) = match self.label.clone() {
            Some(label) => (Some(label), tooltip_text),
            None => (tooltip_text, None),
        };
        let hoverable = !disabled && !checked;
        let rounding = cx.theme().radius;
        let pressed_background = cx.theme().tokens.accent;
        let pressed_foreground = cx.theme().accent_foreground;
        let disabled_background = pressed_background.background.opacity(DISABLED_OPACITY);
        let disabled_foreground = if checked {
            disabled_on_fill(pressed_foreground, cx)
        } else {
            window.text_style().color.opacity(DISABLED_OPACITY)
        };
        let disabled_border = cx.theme().border.opacity(DISABLED_OPACITY);
        let outline = self.variant == ToggleVariant::Outline;
        let instance_style = self.style.clone();
        let (border_corners, border_edges) =
            super::logical_corners_edges(self.border_corners, self.border_edges, cx);

        BaseToggle::new(self.id)
            .track_focus(&focus_handle)
            .pressed(checked)
            .disabled(disabled)
            .when_some(accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .when_some(description, |this, description| {
                this.aria_description(description)
            })
            .when_some(self.on_click, |this, on_click| {
                this.on_change(move |next, _, window, cx| on_click(&next, window, cx))
            })
            .flex_row_dir(cx)
            .line_height(relative(1.25))
            .items_center()
            .justify_center()
            .map(|this| match self.size {
                Size::XSmall => this.min_w_5().h_5().px_0p5().text_xs(),
                Size::Small => this.min_w_6().h_6().px_1().text_sm(),
                Size::Large => this.min_w_9().h_9().px_3().text_base(),
                _ => this.min_w_8().h_8().px_2().text_sm(),
            })
            .when(border_corners.top_left, |this| this.rounded_tl(rounding))
            .when(border_corners.top_right, |this| this.rounded_tr(rounding))
            .when(border_corners.bottom_left, |this| this.rounded_bl(rounding))
            .when(border_corners.bottom_right, |this| {
                this.rounded_br(rounding)
            })
            .when(outline, |this| {
                this.when(border_edges.left, |this| this.border_l_1())
                    .when(border_edges.right, |this| this.border_r_1())
                    .when(border_edges.top, |this| this.border_t_1())
                    .when(border_edges.bottom, |this| this.border_b_1())
                    .border_color(cx.theme().border)
                    .bg(cx.theme().tokens.background)
            })
            // Always register the hover style: GPUI only refreshes the cached
            // hover state while one is present. If a checked toggle skipped it,
            // the stale state would paint its label in the hover color once
            // something else unchecks it while the pointer rests elsewhere.
            .hover(|this| {
                if !hoverable {
                    return this;
                }
                this.bg(cx.theme().tokens.accent)
                    .text_color(cx.theme().accent_foreground)
            })
            .styles(|styles| {
                styles
                    .pressed(|style| {
                        style
                            .bg(pressed_background)
                            .text_color(pressed_foreground)
                            .refine_style(&instance_style)
                    })
                    .disabled(|style| {
                        style
                            .text_color(disabled_foreground)
                            .when(checked, |style| style.bg(disabled_background))
                            .when(outline, |style| style.border_color(disabled_border))
                            .refine_style(&instance_style)
                    })
            })
            .refine_style(&self.style)
            .children(self.children)
            // Keyboard focus must be visible on its own: in a segmented group
            // the focused item is otherwise indistinguishable from the rest.
            .when(focus_visible, |this| {
                focus_style_in(
                    this,
                    FocusLine::Edge,
                    self.focus_ring_layer.as_ref(),
                    window,
                    cx,
                )
            })
            .map(|this| self.tooltip.apply(this))
    }
}

/// A group of toggles.
#[derive(IntoElement)]
pub struct ToggleGroup {
    id: ElementId,
    style: StyleRefinement,
    size: Size,
    variant: ToggleVariant,
    disabled: bool,
    segmented: bool,
    single: bool,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    items: Vec<Toggle>,
    on_click: Option<Rc<dyn Fn(&Vec<bool>, &mut Window, &mut App) + 'static>>,
}

impl ToggleGroup {
    /// Create a new ToggleGroup element.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            size: Size::default(),
            variant: ToggleVariant::default(),
            disabled: false,
            segmented: false,
            single: false,
            accessibility_label: None,
            accessibility_id: None,
            items: Vec::new(),
            on_click: None,
        }
    }

    /// Add a child [`Toggle`] to the group.
    pub fn child(mut self, toggle: impl Into<Toggle>) -> Self {
        self.items.push(toggle.into());
        self
    }

    /// Add multiple [`Toggle`]s to the group.
    pub fn children(mut self, children: impl IntoIterator<Item = impl Into<Toggle>>) -> Self {
        self.items.extend(children.into_iter().map(Into::into));
        self
    }

    /// Set the callback to be called when the toggle group changes.
    ///
    /// The `&Vec<bool>` parameter represents the new check state of each [`Toggle`] in the group.
    /// In a [`single`](Self::single) group at most one of them is `true`.
    pub fn on_click(
        mut self,
        on_click: impl Fn(&Vec<bool>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(on_click));
        self
    }

    /// Render the group as a connected segmented control.
    ///
    /// This only changes the look: it removes the default gap and joins
    /// adjacent item borders into a single segmented outline. Pair it with
    /// [`single`](Self::single) for an exclusive choice.
    pub fn segmented(mut self) -> Self {
        self.segmented = true;
        self
    }

    /// Let at most one item be checked at a time.
    ///
    /// A click on an unchecked item checks it and clears the others. A click
    /// on the checked item clears it, so the group can also hold no selection.
    /// The caller keeps at most one item `checked`; the group does not
    /// reconcile a state in which several are.
    pub fn single(mut self) -> Self {
        self.single = true;
        self
    }

    /// Set the name a screen reader announces for the group, such as
    /// "Working days" for a row of weekday toggles.
    ///
    /// The group is exposed as a toolbar, and each toggle is named on its own;
    /// this names what the toggles are for. Nothing is added to the screen.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }
}

impl Sizable for ToggleGroup {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl ToggleVariants for ToggleGroup {
    fn with_variant(mut self, variant: ToggleVariant) -> Self {
        self.variant = variant;
        self
    }
}

impl Disableable for ToggleGroup {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for ToggleGroup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ToggleGroup {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let disabled = self.disabled;
        let single = self.single;
        let items_len = self.items.len();
        // One shared snapshot: every item computes its own next state,
        // because a keyboard click runs only the focused item's listener,
        // never the group's.
        let checks = Rc::new(
            self.items
                .iter()
                .map(|item| item.checked)
                .collect::<Vec<bool>>(),
        );
        let on_click = self.on_click;
        // Adjacent segments touch, so the focused one's ring is painted above
        // the rest rather than under its right-hand neighbour.
        let focus_ring_layer = (self.segmented && items_len > 1).then(FocusRingLayer::default);

        BaseToggleGroup::new(self.id)
            .axis(Axis::Horizontal)
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            // Each item owns its click, so the group itself listens for none.
            .child(
                crate::h_flex()
                    .flex_row_dir(cx)
                    .items_center()
                    .when(!self.segmented, |this| this.gap_2())
                    .refine_style(&self.style)
                    .children(self.items.into_iter().enumerate().map({
                        {
                            let focus_ring_layer = focus_ring_layer.clone();
                            move |(ix, mut item)| {
                                item.focus_ring_layer = focus_ring_layer.clone();
                                let item = if !self.segmented || items_len == 1 {
                                    item
                                } else if ix == 0 {
                                    item.border_corners(Corners {
                                        top_left: true,
                                        top_right: false,
                                        bottom_left: true,
                                        bottom_right: false,
                                    })
                                    .border_edges(Edges {
                                        left: true,
                                        top: true,
                                        right: true,
                                        bottom: true,
                                    })
                                } else if ix == items_len - 1 {
                                    item.border_corners(Corners {
                                        top_left: false,
                                        top_right: true,
                                        bottom_left: false,
                                        bottom_right: true,
                                    })
                                    .border_edges(Edges {
                                        left: false,
                                        top: true,
                                        right: true,
                                        bottom: true,
                                    })
                                } else {
                                    item.border_corners(Corners {
                                        top_left: false,
                                        top_right: false,
                                        bottom_left: false,
                                        bottom_right: false,
                                    })
                                    .border_edges(Edges {
                                        left: false,
                                        top: true,
                                        right: true,
                                        bottom: true,
                                    })
                                };

                                let effective_disabled = disabled || item.disabled;
                                let checks = checks.clone();
                                let on_click = on_click.clone();
                                item.disabled(effective_disabled)
                                    .with_size(self.size)
                                    .with_variant(self.variant)
                                    // Overridden even without a group callback,
                                    // so an item's own never runs.
                                    .on_click(move |_, window, cx| {
                                        let Some(on_click) = on_click.as_ref() else {
                                            return;
                                        };
                                        // A single group clears every other
                                        // item; activating its checked item
                                        // still flips that one off.
                                        let mut next = if single {
                                            vec![false; checks.len()]
                                        } else {
                                            checks.as_ref().clone()
                                        };
                                        next[ix] = !checks[ix];
                                        on_click(&next, window, cx);
                                    })
                            }
                        }
                    }))
                    .when_some(focus_ring_layer, |this, layer| this.child(layer.overlay())),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IconName, Theme, h_flex};
    use gpui::{
        Context, Hsla, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Render,
        StatefulInteractiveElement, TestAppContext, VisualTestContext, div, point, px,
    };
    use std::cell::{Cell, RefCell};

    struct ToggleHarness {
        disabled: bool,
        changes: Rc<RefCell<Vec<bool>>>,
        parent_clicks: Rc<Cell<usize>>,
    }

    impl Render for ToggleHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let changes = self.changes.clone();
            let parent_clicks = self.parent_clicks.clone();
            h_flex()
                .id("toggle-parent")
                .tab_group()
                .size(px(100.))
                .on_click(move |_, _, _| parent_clicks.set(parent_clicks.get() + 1))
                .child(
                    Toggle::new("toggle")
                        .label("Bold")
                        .disabled(self.disabled)
                        .size_full()
                        .on_click(move |next, _, _| changes.borrow_mut().push(*next)),
                )
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        disabled: bool,
    ) -> (
        &mut VisualTestContext,
        Rc<RefCell<Vec<bool>>>,
        Rc<Cell<usize>>,
    ) {
        cx.update(crate::init);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let parent_clicks = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let changes = changes.clone();
            let parent_clicks = parent_clicks.clone();
            move |_, _| ToggleHarness {
                disabled,
                changes,
                parent_clicks,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, changes, parent_clicks)
    }

    fn activate_key(cx: &mut VisualTestContext, key: &str) {
        let keystroke =
            cx.update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    /// Draw the frame a group schedules once it has chosen its tab stop.
    fn install_tab_stop(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }

    #[gpui::test]
    fn canonical_pointer_activation_fires_once_and_focuses(cx: &mut TestAppContext) {
        let (cx, changes, _) = harness(cx, false);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        assert_eq!(changes.borrow().as_slice(), &[true]);
        cx.update(|window, cx| assert!(window.focused(cx).is_some()));
    }

    #[gpui::test]
    fn canonical_toggle_supports_tab_enter_and_space(cx: &mut TestAppContext) {
        let (cx, changes, _) = harness(cx, false);
        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| assert!(window.focused(cx).is_some()));
        activate_key(cx, "enter");
        activate_key(cx, "space");
        assert_eq!(changes.borrow().as_slice(), &[true, true]);
    }

    #[gpui::test]
    fn canonical_disabled_toggle_is_inert_and_blocks_parent(cx: &mut TestAppContext) {
        let (cx, changes, parent_clicks) = harness(cx, true);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        assert!(changes.borrow().is_empty());
        assert_eq!(parent_clicks.get(), 0);
    }

    struct ToggleGroupHarness {
        install_group_callback: bool,
        child_clicks: Rc<Cell<usize>>,
        group_changes: Rc<RefCell<Vec<Vec<bool>>>>,
    }

    impl Render for ToggleGroupHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let child_clicks = self.child_clicks.clone();
            let mut group = ToggleGroup::new("toggle-group")
                .w(px(120.))
                .child(
                    Toggle::new("one")
                        .label("One")
                        .checked(true)
                        .on_click(move |_, _, _| child_clicks.set(child_clicks.get() + 1)),
                )
                .child(Toggle::new("two").label("Two"));
            if self.install_group_callback {
                let changes = self.group_changes.clone();
                group = group.on_click(move |next, _, _| changes.borrow_mut().push(next.clone()));
            }
            group
        }
    }

    fn toggle_group_harness(
        cx: &mut TestAppContext,
        install_group_callback: bool,
    ) -> (
        &mut VisualTestContext,
        Rc<Cell<usize>>,
        Rc<RefCell<Vec<Vec<bool>>>>,
    ) {
        cx.update(crate::init);
        let child_clicks = Rc::new(Cell::new(0));
        let group_changes = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let child_clicks = child_clicks.clone();
            let group_changes = group_changes.clone();
            move |_, _| ToggleGroupHarness {
                install_group_callback,
                child_clicks,
                group_changes,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, child_clicks, group_changes)
    }

    #[gpui::test]
    fn legacy_toggle_group_overrides_child_callback_even_without_group_callback(
        cx: &mut TestAppContext,
    ) {
        let (cx, child_clicks, changes) = toggle_group_harness(cx, false);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        assert_eq!(child_clicks.get(), 0);
        assert!(changes.borrow().is_empty());
    }

    #[gpui::test]
    fn legacy_toggle_group_pointer_flips_only_the_clicked_rendered_value(cx: &mut TestAppContext) {
        let (cx, child_clicks, changes) = toggle_group_harness(cx, true);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        assert_eq!(child_clicks.get(), 0);
        assert_eq!(changes.borrow().as_slice(), &[vec![false, false]]);
    }

    #[gpui::test]
    fn toggle_group_keyboard_click_reaches_the_group_callback(cx: &mut TestAppContext) {
        let (cx, child_clicks, changes) = toggle_group_harness(cx, true);
        install_tab_stop(cx);
        cx.update(|window, cx| window.focus_next(cx));
        activate_key(cx, "enter");
        assert_eq!(child_clicks.get(), 0);
        assert_eq!(changes.borrow().as_slice(), &[vec![false, false]]);
    }

    #[gpui::test]
    fn a_keyboard_click_on_a_single_group_clears_the_checked_item(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let changes = changes.clone();
            move |_, _| SelectionHarness {
                single: true,
                changes,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        install_tab_stop(cx);
        // The first item is checked; keyboard activation clears it, as a
        // pointer click on it does.
        cx.update(|window, cx| window.focus_next(cx));
        activate_key(cx, "enter");
        assert_eq!(changes.borrow().as_slice(), &[vec![false, false, false]]);
    }

    /// Three 60 px items with no gap, so the pointer reaches each of them at
    /// a known x: the first is checked.
    struct SelectionHarness {
        single: bool,
        changes: Rc<RefCell<Vec<Vec<bool>>>>,
    }

    impl Render for SelectionHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let changes = self.changes.clone();
            ToggleGroup::new("selection")
                .segmented()
                .when(self.single, ToggleGroup::single)
                .child(Toggle::new("one").label("One").w(px(60.)).checked(true))
                .child(Toggle::new("two").label("Two").w(px(60.)))
                .child(Toggle::new("three").label("Three").w(px(60.)))
                .on_click(move |next, _, _| changes.borrow_mut().push(next.clone()))
        }
    }

    fn selection_harness(
        cx: &mut TestAppContext,
        single: bool,
    ) -> (&mut VisualTestContext, Rc<RefCell<Vec<Vec<bool>>>>) {
        cx.update(crate::init);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let changes = changes.clone();
            move |_, _| SelectionHarness { single, changes }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, changes)
    }

    #[gpui::test]
    fn single_toggle_group_moves_the_check_to_the_clicked_item(cx: &mut TestAppContext) {
        let (cx, changes) = selection_harness(cx, true);
        cx.simulate_click(point(px(90.), px(16.)), Modifiers::default());
        assert_eq!(changes.borrow().as_slice(), &[vec![false, true, false]]);
    }

    #[gpui::test]
    fn single_toggle_group_clears_the_checked_item_when_it_is_clicked(cx: &mut TestAppContext) {
        let (cx, changes) = selection_harness(cx, true);
        cx.simulate_click(point(px(30.), px(16.)), Modifiers::default());
        assert_eq!(changes.borrow().as_slice(), &[vec![false, false, false]]);
    }

    #[gpui::test]
    fn multi_toggle_group_keeps_the_other_checked_items(cx: &mut TestAppContext) {
        let (cx, changes) = selection_harness(cx, false);
        cx.simulate_click(point(px(90.), px(16.)), Modifiers::default());
        assert_eq!(changes.borrow().as_slice(), &[vec![true, true, false]]);
    }

    /// Records the text color the toggle hands down to its content.
    #[derive(IntoElement)]
    struct ContentColor(Rc<Cell<Option<Hsla>>>);

    impl RenderOnce for ContentColor {
        fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
            self.0.set(Some(window.text_style().color));
            div().w(px(40.)).h(px(16.))
        }
    }

    /// A single group of two 60 px items that owns its selection; the first
    /// item reports the text color it passes to its content.
    struct ContentColorHarness {
        checked: Option<usize>,
        color: Rc<Cell<Option<Hsla>>>,
    }

    impl Render for ContentColorHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            ToggleGroup::new("selection")
                .segmented()
                .single()
                .child(
                    Toggle::new("one")
                        .w(px(60.))
                        .checked(self.checked == Some(0))
                        .child(ContentColor(self.color.clone())),
                )
                .child(
                    Toggle::new("two")
                        .label("Two")
                        .w(px(60.))
                        .checked(self.checked == Some(1)),
                )
                .on_click(cx.listener(|this, next: &Vec<bool>, _, cx| {
                    this.checked = next.iter().position(|checked| *checked);
                    cx.notify();
                }))
        }
    }

    #[gpui::test]
    fn an_item_unchecked_from_elsewhere_drops_its_hover_color(cx: &mut TestAppContext) {
        let (foreground, accent_foreground) = cx.update(|cx| {
            crate::init(cx);
            let theme = Theme::global_mut(cx);
            theme.foreground = gpui::black();
            theme.accent_foreground = gpui::white();
            (theme.foreground, theme.accent_foreground)
        });
        let color = Rc::new(Cell::new(None));
        let (_, cx) = cx.add_window_view({
            let color = color.clone();
            move |_, _| ContentColorHarness {
                checked: None,
                color,
            }
        });
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        // The pointer starts at the window origin, over the first item; GPUI
        // Fast notes that hover when it paints, so rest it below the group.
        cx.simulate_mouse_move(point(px(30.), px(100.)), None, Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(foreground));

        // Hover the first item and check it, then rest the pointer on the second.
        cx.simulate_mouse_move(point(px(30.), px(16.)), None, Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(accent_foreground));
        cx.simulate_click(point(px(30.), px(16.)), Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(accent_foreground));
        cx.simulate_mouse_move(point(px(90.), px(16.)), None, Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(accent_foreground));

        // Checking the second item unchecks the first while the pointer is
        // elsewhere, so its content goes back to the plain foreground.
        cx.simulate_click(point(px(90.), px(16.)), Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(foreground));
    }

    #[gpui::test]
    fn accessibility_label_names_the_group(cx: &mut TestAppContext) {
        struct Harness;
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                ToggleGroup::new("days")
                    .accessibility_label("Working days")
                    .child(Toggle::new("mon").label("Mon"))
                    .child(Toggle::new("tue").label("Tue"))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Harness);
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let tree = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("the accessibility tree is captured");
        let tree: serde_json::Value = serde_json::from_str(&tree).expect("tree json parses");
        let toolbars = tree["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .filter(|node| node["aria"]["role"] == "Toolbar")
            .collect::<Vec<_>>();
        assert_eq!(toolbars.len(), 1, "{tree:#}");
        assert_eq!(toolbars[0]["aria"]["label"], "Working days", "{tree:#}");
    }

    #[cfg(feature = "test-support")]
    struct NamingHarness;

    #[cfg(feature = "test-support")]
    impl Render for NamingHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ToggleGroup::new("names")
                .segmented()
                .child(Toggle::new("labelled").label("Bold"))
                .child(
                    Toggle::new("described")
                        .label("Italic")
                        .tooltip("Italic (Ctrl+I)"),
                )
                .child(
                    Toggle::new("icon-only")
                        .icon(IconName::Check)
                        .tooltip("Underline"),
                )
        }
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn the_label_names_the_toggle_and_the_tooltip_falls_back(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| NamingHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, _| {
            let find = |id: &'static str| {
                gpui_base::test_support::find(window, &[], &ElementId::from(id))
                    .expect("the toggle is observed")
            };
            assert_eq!(find("labelled").label(), Some("Bold"));
            let described = find("described");
            assert_eq!(described.label(), Some("Italic"));
            assert_eq!(described.description(), Some("Italic (Ctrl+I)"));
            assert_eq!(find("icon-only").label(), Some("Underline"));
        });
    }

    struct FocusHarness;

    impl Render for FocusHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ToggleGroup::new("focus")
                .segmented()
                .child(Toggle::new("one").label("One").w(px(60.)))
                .child(Toggle::new("two").label("Two").w(px(60.)))
        }
    }

    #[gpui::test]
    fn keyboard_focus_in_a_group_draws_a_focus_line(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| FocusHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        install_tab_stop(cx);
        assert!(cx.debug_bounds("focus-ring").is_none());

        // Pointer-style focus draws nothing, as with Button.
        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("focus-ring").is_none());

        // Keyboard focus draws the line on the focused item only.
        cx.simulate_keystrokes("right");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let ring = cx
            .debug_bounds("focus-ring")
            .expect("a keyboard-focused toggle must show focus");
        // The ring surrounds the second item only (it may sit just outside it).
        assert!(ring.origin.x > px(50.), "{ring:?}");
        assert!(ring.size.width < px(80.), "{ring:?}");
    }

    struct FilledFocusHarness;

    impl Render for FilledFocusHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let primary = cx.theme().primary;
            div().p(px(10.)).child(
                ToggleGroup::new("filled")
                    .segmented()
                    .single()
                    .outline()
                    .child(
                        Toggle::new("one")
                            .label("One")
                            .w(px(60.))
                            .checked(true)
                            .bg(primary)
                            .border_color(primary),
                    )
                    .child(Toggle::new("two").label("Two").w(px(60.))),
            )
        }
    }

    #[gpui::test]
    fn the_first_segment_keeps_its_whole_outside_ring(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| FilledFocusHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // The usual outside ring, around the checked first item; the group
        // paints it after the second item, which would otherwise cover its
        // right-hand side.
        let ring = cx
            .debug_bounds("focus-ring")
            .expect("a keyboard-focused segment must show its ring");
        assert!(ring.origin.x < px(10.), "{ring:?}");
        assert!(ring.origin.x + ring.size.width > px(70.), "{ring:?}");
        assert!(ring.origin.x + ring.size.width < px(80.), "{ring:?}");
    }

    #[test]
    fn instance_style_remains_the_final_visual_override() {
        let toggle = Toggle::new("styled").checked(true).opacity(0.37);
        assert_eq!(toggle.style.opacity, Some(0.37));
    }

    #[gpui::test]
    fn test_toggle_builder(_cx: &mut gpui::TestAppContext) {
        let toggle = Toggle::new("complex-toggle")
            .label("Enable Feature")
            .icon(IconName::Check)
            .checked(true)
            .outline()
            .large()
            .disabled(false)
            .on_click(|_, _, _| {});

        assert_eq!(toggle.children.len(), 2); // label + icon
        assert!(toggle.checked);
        assert_eq!(toggle.variant, ToggleVariant::Outline);
        assert_eq!(toggle.size, Size::Large);
        assert!(!toggle.disabled);
        assert!(toggle.on_click.is_some());
    }

    #[gpui::test]
    fn test_toggle_group_builder(_cx: &mut gpui::TestAppContext) {
        let group = ToggleGroup::new("complex-group")
            .child(Toggle::new("toggle1").label("Option 1"))
            .child(Toggle::new("toggle2").label("Option 2").checked(true))
            .child(Toggle::new("toggle3").label("Option 3"))
            .outline()
            .large()
            .segmented()
            .single()
            .disabled(false)
            .on_click(|_, _, _| {});

        assert_eq!(group.items.len(), 3);
        assert_eq!(group.variant, ToggleVariant::Outline);
        assert_eq!(group.size, Size::Large);
        assert!(group.segmented);
        assert!(group.single);
        assert!(!group.disabled);
        assert!(group.on_click.is_some());
    }
}
