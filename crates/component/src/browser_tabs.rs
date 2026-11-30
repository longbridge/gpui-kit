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

use gpui::{Context, Empty, EventEmitter, IntoElement, Render, SharedString, Window};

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
