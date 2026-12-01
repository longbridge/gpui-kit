//! Browser-style closable tabs with a dirty indicator.
//!
//! [`BrowserTabsState`] owns the tab list and the selection in an `Entity`;
//! [`BrowserTabs`] renders the strip. Create the state with
//! [`BrowserTabsState::new`], push tabs in via
//! [`BrowserTabsState::add_tab`], and react to user actions by subscribing to
//! [`BrowserTabsEvent`] with `cx.subscribe(&state, ...)`.
//!
//! ```text
//! let tabs = cx.new(|cx| {
//!     BrowserTabsState::new(window, cx)
//!         .with_tab(BrowserTab::new("readme", "README.md"))
//!         .with_tab(BrowserTab::new("theme", "theme.rs").dirty(true))
//! });
//! cx.subscribe(&tabs, |this, _, event: &BrowserTabsEvent, cx| match event {
//!     BrowserTabsEvent::NewRequested => { /* this adds the next tab itself */ }
//!     _ => {}
//! });
//! ```
//!
//! Each [`BrowserTab`] carries a stable string id, a label, an optional icon
//! and a `dirty` flag. The dirty flag paints a small accent dot to signal
//! unsaved changes. The active tab fills with the panel colour so it visually
//! merges with the surface below.
//!
//! The strip is a GPUI Kit port of egui-elegance's `BrowserTabs`
//! (MIT OR Apache-2.0). Geometry is carried over 1:1 from that reference —
//! the pixel constants below cite it — while colours and radii resolve from
//! the active theme's semantic tokens, the same mechanism the reference
//! applies with its own palette. Fixed pixels keep the reference geometry
//! (an audited exception, see design-guides, "Zoom, base font, and `rem`").

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Empty, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Pixels, Render, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px,
};

use crate::{ActiveTheme, Icon, IconName, h_flex};

/// Close slot edge, matching the dock tab bar's close `Button` (`xsmall`,
/// a 20 px icon button carrying a 12 px glyph).
const CLOSE_SLOT_SIZE: Pixels = px(20.);
/// Close glyph edge — the `Button` xsmall icon size.
const CLOSE_ICON_SIZE: Pixels = px(12.);
/// Unsaved-changes dot diameter, matching a `BadgeVariant::Dot`.
const DIRTY_SIZE: Pixels = px(6.);
/// "+" button edge, matching an icon-only `Button` at `small` (`size_6`).
const NEW_BUTTON_SIZE: Pixels = px(24.);
/// "+" glyph edge — the small icon `Button`'s glyph size (`size_3p5`).
const NEW_BUTTON_ICON_SIZE: Pixels = px(14.);
/// Lowest selectable width of one tab cell, enforced by
/// [`BrowserTabs::min_tab_width`] (`w_16` on the rem scale).
const MIN_TAB_WIDTH_FLOOR: Pixels = px(64.);
/// Default width bounds of one tab cell (`w_32` and `w_56` on the rem
/// scale).
const DEFAULT_MIN_TAB_WIDTH: Pixels = px(128.);
const DEFAULT_MAX_TAB_WIDTH: Pixels = px(224.);
/// Hover group shared by every tab cell, so hovering the cell lights up its
/// label, icon and close glyph together.
const CELL_GROUP: &str = "browser-tab";

/// Spacing resolved from the theme's spacing tokens once per render.
///
/// The scale (2, 4, 8, 12, 16 px steps) carries the whole strip: parts of
/// one cell sit one step apart, cells touch at the tightest step, and the
/// strip insets its content a step further.
struct StripMetrics {
    /// Inset between the strip edge and the first cell (`sm`).
    strip_padding_x: Pixels,
    strip_padding_top: Pixels,
    /// Space between two cells, and the base gap ahead of the "+" button
    /// (`xxs`, the same gap a segmented `TabBar` uses).
    cell_gap: Pixels,
    /// Horizontal padding inside one cell (`md`, the default `Tab` label
    /// padding).
    cell_padding_x: Pixels,
    /// Vertical padding inside one cell (`xs`).
    cell_padding_y: Pixels,
    /// Gap between a cell's icon, label and trailing controls (`sm`, the
    /// default `Button`'s content gap).
    content_gap: Pixels,
    /// Space between the dirty dot and the close slot (`xs`, the `Tab`
    /// part gap).
    trailing_gap: Pixels,
    /// Extra space ahead of the "+" button beyond the cell gap (`xxs`).
    new_button_margin: Pixels,
    /// Lift of the "+" button above the strip's bottom rule (`xxs`, an
    /// optical correction so the square clears the hairline).
    new_button_lift: Pixels,
}

impl StripMetrics {
    fn new(cx: &App) -> Self {
        let spacing = cx.theme().spacing_tokens();
        Self {
            strip_padding_x: spacing.sm,
            strip_padding_top: spacing.sm,
            cell_gap: spacing.xxs,
            cell_padding_x: spacing.md,
            cell_padding_y: spacing.xs,
            content_gap: spacing.sm,
            trailing_gap: spacing.xs,
            new_button_margin: spacing.xxs,
            new_button_lift: spacing.xxs,
        }
    }
}

/// A single tab of a [`BrowserTabsState`] strip.
#[derive(Clone)]
#[non_exhaustive]
pub struct BrowserTab {
    id: SharedString,
    label: SharedString,
    icon: Option<crate::Icon>,
    dirty: bool,
}

impl std::fmt::Debug for BrowserTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserTab")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("icon", &self.icon.is_some())
            .field("dirty", &self.dirty)
            .finish()
    }
}

impl BrowserTab {
    /// Create a tab with a stable `id` and a display `label`. The id drives
    /// selection, the close events and the strip's internal element ids.
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            dirty: false,
        }
    }

    /// Set a leading icon.
    pub fn icon(mut self, icon: impl Into<crate::Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Mark or clear the unsaved-changes dot.
    pub fn dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// The stable identifier used to track selection and emit events.
    pub fn id(&self) -> &SharedString {
        &self.id
    }

    /// The display label. It is truncated with an ellipsis when it does not
    /// fit the cell.
    pub fn label(&self) -> &SharedString {
        &self.label
    }

    /// The leading icon, if any. Readable as [`Self::icon_ref`] because the
    /// field-name setter takes the builder position.
    pub fn icon_ref(&self) -> Option<&crate::Icon> {
        self.icon.as_ref()
    }

    /// Whether the unsaved-changes dot shows.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
}

/// Events emitted by [`BrowserTabsState`] in response to user interaction.
///
/// Programmatic [`BrowserTabsState::add_tab`] and
/// [`BrowserTabsState::remove_tab`] calls never emit; only clicks do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserTabsEvent {
    /// The user changed the active tab. Carries the id of the newly-active
    /// tab. Closing a tab also emits this for the tab that took over.
    Activated(SharedString),
    /// The user clicked the close (×) button of a tab. The tab has already
    /// been removed from the state when this fires; the subscriber can free
    /// any associated state.
    Closed(SharedString),
    /// The user clicked the trailing "+" button. The strip does NOT add a
    /// tab automatically; the subscriber decides label, icon and id, and
    /// calls [`BrowserTabsState::add_tab`].
    NewRequested,
}

/// State of a browser-style closable tab strip, rendered by [`BrowserTabs`].
///
/// Only user interaction emits [`BrowserTabsEvent`]s; subscribe with
/// `cx.subscribe(&state, ...)` (see [`BrowserTabsEvent`]).
#[non_exhaustive]
pub struct BrowserTabsState {
    tabs: Vec<BrowserTab>,
    selected: Option<SharedString>,
}

impl EventEmitter<BrowserTabsEvent> for BrowserTabsState {}

impl BrowserTabsState {
    /// Create an empty strip state.
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self {
            tabs: Vec::new(),
            selected: None,
        }
    }

    /// Push a tab at construction time (builder form). See [`Self::add_tab`].
    pub fn with_tab(mut self, tab: BrowserTab) -> Self {
        self.add_tab(tab);
        self
    }

    /// Append a tab. If no tab is currently selected, the new tab becomes
    /// the active one. Subsequent calls don't change the active tab.
    pub fn add_tab(&mut self, tab: BrowserTab) {
        if self.selected.is_none() {
            self.selected = Some(tab.id.clone());
        }
        self.tabs.push(tab);
    }

    /// Remove a tab by id. If the removed tab was active, selection moves
    /// to the next tab, or to the previous one when the last tab was
    /// removed. Returns `true` if a tab was actually removed.
    ///
    /// This never emits [`BrowserTabsEvent::Activated`]; the view emits it
    /// on the user's close click (see [`BrowserTabsEvent::Closed`]).
    pub fn remove_tab(&mut self, id: &str) -> bool {
        let Some(pos) = self.tabs.iter().position(|tab| tab.id.as_ref() == id) else {
            return false;
        };
        let was_selected = self.selected.as_deref() == Some(id);
        self.tabs.remove(pos);
        if was_selected {
            self.selected = self
                .tabs
                .get(pos)
                .or_else(|| self.tabs.get(pos.saturating_sub(1)))
                .map(|tab| tab.id.clone());
        }
        true
    }

    /// The active tab's id, if any.
    pub fn selected(&self) -> Option<SharedString> {
        self.selected.clone()
    }

    /// Borrow the underlying tab list.
    pub fn tabs(&self) -> &[BrowserTab] {
        &self.tabs
    }

    /// Activate a tab in response to a click. Emits
    /// [`BrowserTabsEvent::Activated`] only when the selection actually
    /// changes; clicking the active tab emits nothing.
    fn activate(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(id.as_ref()) {
            self.selected = Some(id.clone());
            cx.emit(BrowserTabsEvent::Activated(id.clone()));
            cx.notify();
        }
    }

    /// Close a tab in response to its close button. Removes the tab, emits
    /// [`BrowserTabsEvent::Closed`], then — when a tab took over —
    /// [`BrowserTabsEvent::Activated`] for it, in that order.
    fn close(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.remove_tab(id) {
            cx.emit(BrowserTabsEvent::Closed(id.into()));
            if let Some(active) = self.selected.clone() {
                cx.emit(BrowserTabsEvent::Activated(active));
            }
            cx.notify();
        }
    }

    /// The user asked for a new tab. The strip itself never adds one; the
    /// subscriber decides.
    fn request_new(&mut self, cx: &mut Context<Self>) {
        cx.emit(BrowserTabsEvent::NewRequested);
    }
}

impl Render for BrowserTabsState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// A horizontal strip of browser-style closable tabs, backed by an owned
/// [`BrowserTabsState`].
///
/// The strip keeps the reference's geometry: cells are rounded on their top
/// corners and open at the bottom, so the active cell — filled with the
/// panel background — merges with the surface below and cuts the strip's
/// 1 px bottom rule. Every cell carries a close (×) slot and an
/// unsaved-changes dot; a trailing "+" button emits
/// [`BrowserTabsEvent::NewRequested`].
#[derive(IntoElement)]
#[non_exhaustive]
pub struct BrowserTabs {
    id: gpui::ElementId,
    state: Entity<BrowserTabsState>,
    show_new_button: bool,
    min_tab_width: Pixels,
    max_tab_width: Pixels,
}

impl BrowserTabs {
    /// Create the strip view for `state`. The `id` scopes the strip's
    /// element ids; a page with several strips needs distinct ids. Internal
    /// element ids derive from `id` and the tabs' stable string ids, never
    /// from their positions.
    pub fn new(id: impl Into<gpui::ElementId>, state: &Entity<BrowserTabsState>) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            show_new_button: true,
            min_tab_width: DEFAULT_MIN_TAB_WIDTH,
            max_tab_width: DEFAULT_MAX_TAB_WIDTH,
        }
    }

    /// Whether to show the trailing "+" button. Default: `true`.
    pub fn show_new_button(mut self, show: bool) -> Self {
        self.show_new_button = show;
        self
    }

    /// Minimum width of a single tab, floored at 64 px (`w_16`) so a cell
    /// never collapses below a readable label. Raises
    /// [`Self::max_tab_width`] when it would sit below the minimum.
    pub fn min_tab_width(mut self, width: impl Into<Pixels>) -> Self {
        self.min_tab_width = width.into().max(MIN_TAB_WIDTH_FLOOR);
        if self.max_tab_width < self.min_tab_width {
            self.max_tab_width = self.min_tab_width;
        }
        self
    }

    /// Maximum width of a single tab. Long labels are truncated with an
    /// ellipsis inside it. Never below [`Self::min_tab_width`].
    pub fn max_tab_width(mut self, width: impl Into<Pixels>) -> Self {
        self.max_tab_width = width.into().max(self.min_tab_width);
        self
    }

    /// The close button's id for a tab.
    fn cell_id(&self, tab: &BrowserTab) -> gpui::ElementId {
        gpui::ElementId::NamedChild(Arc::new(self.id.clone()), format!("tab-{}", tab.id).into())
    }

    /// The close button's id for a tab.
    fn close_id(&self, tab: &BrowserTab) -> gpui::ElementId {
        gpui::ElementId::NamedChild(
            Arc::new(self.id.clone()),
            format!("close-{}", tab.id).into(),
        )
    }

    /// One tab cell: leading icon, truncating label, dirty dot and a close
    /// slot. The cell is rounded on its top corners and open at the bottom;
    /// when active, its panel-coloured fill merges with the surface below
    /// and covers the strip's bottom rule (reference `paint_cell`,
    /// tab_paint.rs:156-195, and `paint_strip_border`, tab_paint.rs:321-353).
    fn render_cell(
        &self,
        tab: &BrowserTab,
        is_active: bool,
        colors: &StripColors,
        metrics: &StripMetrics,
    ) -> impl IntoElement {
        let state = self.state.clone();
        let id = tab.id.clone();

        h_flex()
            .id(self.cell_id(tab))
            .group(CELL_GROUP)
            .items_center()
            .text_sm()
            .gap(metrics.content_gap)
            .px(metrics.cell_padding_x)
            .py(metrics.cell_padding_y)
            .min_w(self.min_tab_width)
            .max_w(self.max_tab_width)
            .rounded_tl(colors.radius)
            .rounded_tr(colors.radius)
            .bg(if is_active {
                colors.panel
            } else {
                colors.resting_fill()
            })
            // The outline runs along the top and the sides and stops at the
            // bottom, where the active cell stays open into the panel.
            .border_t_1()
            .border_l_1()
            .border_r_1()
            .border_color(if is_active {
                colors.border
            } else {
                colors.dim_border
            })
            .when(!is_active, |cell| {
                cell.hover(|style| style.bg(colors.hover_fill()))
                    // The strip's rule crosses inactive cells: they repaint
                    // it along their own bottom edge.
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(1.))
                            .bg(colors.border),
                    )
            })
            // Activation only fires when the selection changes; the state
            // method guards it (reference browser_tabs.rs:394-399).
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| state.activate(&id, cx));
            })
            .role(Role::Button)
            .aria_label(tab.label.clone())
            .aria_selected(is_active)
            .when_some(tab.icon.clone(), |cell, icon| {
                cell.child(
                    div()
                        .flex_shrink_0()
                        .text_color(if is_active {
                            colors.accent
                        } else {
                            colors.dim_foreground
                        })
                        .when(!is_active, |this| {
                            this.group_hover(CELL_GROUP, |style| {
                                style.text_color(colors.muted_foreground)
                            })
                        })
                        .child(icon.size(px(12.))),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(if is_active {
                        colors.foreground
                    } else {
                        colors.muted_foreground
                    })
                    .when(!is_active, |this| {
                        this.group_hover(CELL_GROUP, |style| style.text_color(colors.foreground))
                    })
                    .child(tab.label.clone()),
            )
            .child(self.render_cell_trailing(tab, is_active, colors, metrics))
    }

    /// The right-aligned tail of a cell: the dirty dot and the close slot.
    /// The slot keeps its hit area at rest — an inactive cell shows the
    /// glyph only while hovered, but senses clicks always.
    fn render_cell_trailing(
        &self,
        tab: &BrowserTab,
        is_active: bool,
        colors: &StripColors,
        metrics: &StripMetrics,
    ) -> impl IntoElement {
        let state = self.state.clone();
        let id = tab.id.clone();

        let close = div()
            .id(self.close_id(tab))
            .flex()
            .items_center()
            .justify_center()
            .size(CLOSE_SLOT_SIZE)
            .flex_shrink_0()
            .rounded(colors.radius)
            // Clicking × closes without activating: propagation stops so the
            // cell's own on_click never fires (dock/tab_panel.rs:546-583).
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                state.update(cx, |state, cx| state.close(id.as_ref(), cx));
            })
            .role(Role::Button)
            .aria_label(SharedString::from(format!("Close {}", tab.label)))
            // Hover paints the backdrop and the full-strength glyph in one
            // style step (the second `.hover` would replace the first).
            .hover(|style| {
                style
                    .bg(colors.close_hover_fill(is_active))
                    .text_color(colors.foreground)
            })
            .text_color(if is_active {
                colors.muted_foreground
            } else {
                colors.dim_foreground
            })
            .when(!is_active, |close| {
                close
                    .opacity(0.)
                    .group_hover(CELL_GROUP, |style| style.opacity(1.))
            })
            .child(Icon::new(IconName::Close).size(CLOSE_ICON_SIZE));

        h_flex()
            .items_center()
            .ml_auto()
            .gap(metrics.trailing_gap)
            .when(tab.dirty, |trailing| {
                trailing.child(
                    div()
                        .size(DIRTY_SIZE)
                        .flex_shrink_0()
                        .rounded(colors.radius_full)
                        .bg(colors.accent),
                )
            })
            .child(close)
    }

    /// The trailing "+" button: a small icon-button-sized square that emits
    /// [`BrowserTabsEvent::NewRequested`] and never adds a tab itself.
    fn render_new_button(&self, colors: &StripColors, metrics: &StripMetrics) -> impl IntoElement {
        let state = self.state.clone();

        h_flex()
            .id(gpui::ElementId::NamedChild(
                Arc::new(self.id.clone()),
                "new-tab".into(),
            ))
            .justify_center()
            .size(NEW_BUTTON_SIZE)
            .flex_shrink_0()
            .ml(metrics.new_button_margin)
            .mb(metrics.new_button_lift)
            .rounded(colors.radius)
            .text_color(colors.dim_foreground)
            .hover(|style| {
                style
                    .bg(colors.new_button_hover_fill())
                    .text_color(colors.foreground)
            })
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| state.request_new(cx));
            })
            .role(Role::Button)
            .aria_label("New tab")
            .child(Icon::new(IconName::Plus).size(NEW_BUTTON_ICON_SIZE))
    }
}

/// Theme colours resolved once per strip render.
struct StripColors {
    /// The panel the active cell merges into.
    panel: gpui::Hsla,
    /// The strip surface, one step stronger than the panel.
    strip: gpui::Hsla,
    border: gpui::Hsla,
    dim_border: gpui::Hsla,
    foreground: gpui::Hsla,
    muted_foreground: gpui::Hsla,
    dim_foreground: gpui::Hsla,
    accent: gpui::Hsla,
    radius: gpui::Pixels,
    radius_full: gpui::Pixels,
}

impl StripColors {
    /// Cell fill at rest: the strip tinted toward the panel (reference
    /// `mix(strip_bg, p.card, 0.3)`, tab_paint.rs:169-170).
    fn resting_fill(&self) -> gpui::Hsla {
        self.strip.blend(self.panel.opacity(0.3))
    }

    /// Cell fill while hovered (reference `mix(strip_bg, p.card, 0.65)`).
    fn hover_fill(&self) -> gpui::Hsla {
        self.strip.blend(self.panel.opacity(0.65))
    }

    /// Close glyph backdrop while hovered: tinted over the panel on the
    /// active cell, over the strip elsewhere (reference `depth_tint(if
    /// state.active { p.card } else { state.strip_bg }, 0.10)`,
    /// tab_paint.rs:300).
    fn close_hover_fill(&self, is_active: bool) -> gpui::Hsla {
        let base = if is_active { self.panel } else { self.strip };
        base.blend(self.foreground.opacity(0.10))
    }

    /// "+" backdrop while hovered (reference `depth_tint(strip_bg, 0.06)`,
    /// browser_tabs.rs:360-366).
    fn new_button_hover_fill(&self) -> gpui::Hsla {
        self.strip.blend(self.foreground.opacity(0.06))
    }
}

impl RenderOnce for BrowserTabs {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = StripMetrics::new(cx);
        let colors = StripColors {
            panel: theme.background,
            strip: theme.secondary,
            border: theme.border,
            // Inactive outlines keep a suppressed alpha so each cell stays
            // distinct without competing (reference `with_alpha(border, 110)`,
            // tab_paint.rs:177-181).
            dim_border: theme.border.opacity(0.43),
            foreground: theme.foreground,
            muted_foreground: theme.muted_foreground,
            dim_foreground: theme.muted_foreground.opacity(0.6),
            accent: theme.accent,
            radius: theme.radius,
            radius_full: theme.radius_full(),
        };
        let state = self.state.read(cx);

        let cells = state.tabs.iter().map(|tab| {
            let is_active = state.selected.as_deref() == Some(tab.id.as_ref());
            self.render_cell(tab, is_active, &colors, &metrics)
        });

        // The strip's 1 px bottom rule is painted beneath the cells; the
        // active cell's opaque fill covers it, cutting the rule exactly
        // where the panel surface begins.
        h_flex()
            .relative()
            .items_end()
            .w_full()
            .gap(metrics.cell_gap)
            .px(metrics.strip_padding_x)
            .pt(metrics.strip_padding_top)
            .overflow_x_hidden()
            .bg(colors.strip)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(1.))
                    .bg(colors.border),
            )
            .children(cells)
            .when(self.show_new_button, |strip| {
                strip.child(self.render_new_button(&colors, &metrics))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, Subscription, TestAppContext};

    /// A window view owning the state, collecting the strip's events the
    /// way an application would via `cx.subscribe`.
    struct BrowserTabsTest {
        state: Entity<BrowserTabsState>,
        events: Vec<BrowserTabsEvent>,
        _subscription: Subscription,
    }

    impl BrowserTabsTest {
        fn build(
            window: &mut Window,
            cx: &mut Context<Self>,
            build: impl FnOnce(BrowserTabsState) -> BrowserTabsState,
        ) -> Self {
            let state = cx.new(|cx| build(BrowserTabsState::new(window, cx)));
            let _subscription = cx.subscribe(&state, |this, _, event: &BrowserTabsEvent, _| {
                this.events.push(event.clone());
            });
            Self {
                state,
                events: Vec::new(),
                _subscription,
            }
        }
    }

    impl Render for BrowserTabsTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            BrowserTabs::new("browser-tabs-test", &self.state)
        }
    }

    fn open(
        cx: &mut TestAppContext,
        build: impl FnOnce(BrowserTabsState) -> BrowserTabsState,
    ) -> (Entity<BrowserTabsState>, Entity<BrowserTabsTest>) {
        cx.update(crate::init);
        let (harness, _visual) =
            cx.add_window_view(|window, cx| BrowserTabsTest::build(window, cx, build));
        let state = harness.update(cx, |test, _| test.state.clone());
        (state, harness)
    }

    /// Events the harness collected since the last call, after pending
    /// effects flush.
    fn collected(
        cx: &mut TestAppContext,
        harness: &Entity<BrowserTabsTest>,
    ) -> Vec<BrowserTabsEvent> {
        cx.run_until_parked();
        harness.update(cx, |test, _| std::mem::take(&mut test.events))
    }

    #[gpui::test]
    fn test_browser_tabs_builder(cx: &mut TestAppContext) {
        let (state, harness) = open(cx, |state| {
            state
                .with_tab(BrowserTab::new("readme", "README.md"))
                .with_tab(
                    BrowserTab::new("theme", "theme.rs")
                        .icon(Icon::new(IconName::Calendar))
                        .dirty(true),
                )
        });

        // K-1: the state API.
        state.update(cx, |state, _| {
            assert_eq!(state.tabs().len(), 2);
            assert_eq!(state.selected().as_deref(), Some("readme"));
            assert_eq!(state.tabs()[1].label(), "theme.rs");
            assert_eq!(state.tabs()[1].icon_ref().map(|_| "icon"), Some("icon"));
            assert!(state.tabs()[1].is_dirty());
            assert!(!state.tabs()[0].is_dirty());
        });

        // add_tab selects only when the strip was empty.
        state.update(cx, |state, _| {
            assert!(state.remove_tab("readme"));
            assert!(state.remove_tab("theme"));
            assert_eq!(state.selected(), None);
            assert!(!state.remove_tab("theme"), "unknown id removes nothing");
            state.add_tab(BrowserTab::new("new", "New"));
            assert_eq!(state.selected().as_deref(), Some("new"));
        });
        assert_eq!(
            collected(cx, &harness),
            Vec::<BrowserTabsEvent>::new(),
            "programmatic add_tab and remove_tab never emit",
        );

        // Builder options: the "+" toggle and the width bounds, merged into
        // one test (COMPONENT_TEST_RULES: no per-property tests).
        let view = BrowserTabs::new("tabs", &state)
            .show_new_button(false)
            .min_tab_width(px(90.))
            .max_tab_width(px(180.));
        assert!(!view.show_new_button);
        assert_eq!(view.min_tab_width, px(90.));
        assert_eq!(view.max_tab_width, px(180.));

        // The width setters clamp: the minimum floors at 64 px, and the
        // maximum never sits below it.
        let clamped = BrowserTabs::new("tabs", &state)
            .min_tab_width(px(10.))
            .max_tab_width(px(20.));
        assert_eq!(clamped.min_tab_width, px(64.));
        assert_eq!(clamped.max_tab_width, px(64.));
        let raised = BrowserTabs::new("tabs", &state).max_tab_width(px(10.));
        assert_eq!(raised.max_tab_width, px(128.));
    }

    #[gpui::test]
    fn test_browser_tabs_events_and_selection_overflow(cx: &mut TestAppContext) {
        let (state, harness) = open(cx, |state| {
            state
                .with_tab(BrowserTab::new("a", "A"))
                .with_tab(BrowserTab::new("b", "B"))
                .with_tab(BrowserTab::new("c", "C"))
        });

        // Activating the active tab changes nothing (K-2).
        state.update(cx, |state, cx| state.activate(&SharedString::from("a"), cx));
        assert_eq!(collected(cx, &harness), Vec::<BrowserTabsEvent>::new());

        // Activating another tab emits Activated alone.
        state.update(cx, |state, cx| state.activate(&SharedString::from("b"), cx));
        assert_eq!(
            collected(cx, &harness),
            vec![BrowserTabsEvent::Activated("b".into())]
        );

        // Closing the active middle tab: Closed(b), then Activated(c) — the
        // tab that took its place (reference browser_tabs.rs:400-407).
        state.update(cx, |state, cx| state.close("b", cx));
        state.update(cx, |state, _| {
            assert_eq!(state.selected().as_deref(), Some("c"));
        });
        assert_eq!(
            collected(cx, &harness),
            vec![
                BrowserTabsEvent::Closed("b".into()),
                BrowserTabsEvent::Activated("c".into()),
            ]
        );

        // Closing the last tab falls back to the previous one.
        state.update(cx, |state, cx| state.close("c", cx));
        assert_eq!(
            collected(cx, &harness),
            vec![
                BrowserTabsEvent::Closed("c".into()),
                BrowserTabsEvent::Activated("a".into()),
            ]
        );

        // Closing the only tab leaves no selection and emits no Activated.
        state.update(cx, |state, cx| state.close("a", cx));
        assert_eq!(
            collected(cx, &harness),
            vec![BrowserTabsEvent::Closed("a".into())]
        );
        state.update(cx, |state, _| assert_eq!(state.selected(), None));

        // "+" only asks; the strip never adds a tab (K-2).
        state.update(cx, |state, _| state.add_tab(BrowserTab::new("a", "A")));
        state.update(cx, |state, cx| state.request_new(cx));
        assert_eq!(
            collected(cx, &harness),
            vec![BrowserTabsEvent::NewRequested]
        );
        state.update(cx, |state, _| {
            assert_eq!(state.tabs().len(), 1, "NewRequested adds no tab");
        });
    }
}
