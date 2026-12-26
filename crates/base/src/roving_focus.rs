//! Roving keyboard focus for a group of items that is a single tab stop.
//!
//! A group holds its children as erased elements, and each item renders lazily
//! while the group lays out. Publishing the group's registry for the duration
//! of that layout lets the items join it without a typed child API, so items
//! nested in wrappers still count, and the registry always matches what was
//! rendered last.

use std::{cell::RefCell, rc::Rc, thread::LocalKey};

use gpui::{
    AnyElement, App, Axis, Bounds, Element, ElementId, FocusHandle, GlobalElementId,
    InspectorElementId, Keystroke, LayoutId, Pixels, Window,
};

use crate::LayoutDirection;

/// The move a key asks for.
#[derive(Clone, Copy)]
pub(crate) enum Step {
    Next,
    Previous,
    First,
    Last,
}

impl Step {
    /// The step a key asks for in a group that runs along `axis`: Left and
    /// Right, or Up and Down, and Home and End in both. Left and Right swap in
    /// a right-to-left layout. A key with a modifier asks for nothing.
    pub(crate) fn from_keystroke(axis: Axis, keystroke: &Keystroke, cx: &App) -> Option<Self> {
        if keystroke.modifiers.modified() {
            return None;
        }
        let rtl = LayoutDirection::global(cx).is_rtl();
        Some(match (axis, keystroke.key.as_str()) {
            (Axis::Horizontal, "left") if rtl => Self::Next,
            (Axis::Horizontal, "left") => Self::Previous,
            (Axis::Horizontal, "right") if rtl => Self::Previous,
            (Axis::Horizontal, "right") => Self::Next,
            (Axis::Vertical, "up") => Self::Previous,
            (Axis::Vertical, "down") => Self::Next,
            (_, "home") => Self::First,
            (_, "end") => Self::Last,
            _ => return None,
        })
    }

    /// The enabled item of `len` this step reaches from `current`, wrapping at
    /// either end.
    pub(crate) fn target(
        self,
        current: usize,
        len: usize,
        is_enabled: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let enabled = |ix: &usize| is_enabled(*ix);
        match self {
            Self::First => (0..len).find(enabled),
            Self::Last => (0..len).rev().find(enabled),
            Self::Next => (current + 1..len).chain(0..=current).find(enabled),
            Self::Previous => (0..current).rev().chain((current..len).rev()).find(enabled),
        }
    }
}

/// An item registered with its group during the group's layout, in tree order.
pub(crate) trait RovingEntry: Sized + 'static {
    /// The groups of these items that are laying out, innermost last.
    fn stack() -> &'static LocalKey<RovingStack<Self>>;

    fn focus_handle(&self) -> &FocusHandle;

    /// Whether `Tab` enters the group here, as on the checked radio.
    fn is_selected(&self) -> bool;

    fn is_disabled(&self) -> bool;
}

/// See [`RovingFocusScope::registry`] for what `None` stands for.
pub(crate) type RovingStack<T> = RefCell<Vec<Option<RovingRegistryRef<T>>>>;

pub(crate) type RovingRegistryRef<T> = Rc<RefCell<RovingRegistry<T>>>;

pub(crate) struct RovingRegistry<T> {
    pub(crate) entries: Vec<T>,
    /// The item that is the group's single tab stop, chosen after the last
    /// layout. Items read it while they render.
    stop: Option<FocusHandle>,
}

impl<T> Default for RovingRegistry<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            stop: None,
        }
    }
}

impl<T: RovingEntry> RovingRegistry<T> {
    /// The registry of the group currently laying out, if any.
    pub(crate) fn current() -> Option<RovingRegistryRef<T>> {
        T::stack().with(|stack| stack.borrow().last().cloned().flatten())
    }

    /// Whether the container currently laying out moves focus among these
    /// items itself, so a group inside it must not.
    pub(crate) fn is_suspended() -> bool {
        T::stack().with(|stack| matches!(stack.borrow().last(), Some(None)))
    }

    pub(crate) fn is_stop(&self, focus_handle: &FocusHandle) -> bool {
        self.stop.as_ref() == Some(focus_handle)
    }

    pub(crate) fn register(&mut self, entry: T) {
        self.entries.push(entry);
    }

    /// Make exactly one enabled item the group's tab stop: the focused item
    /// while the group has focus, otherwise the selected item, otherwise the
    /// first. Returns `true` when the chosen stop changed and items need
    /// another render.
    fn sync_tab_stop(&mut self, window: &Window) -> bool {
        let enabled = || self.entries.iter().filter(|entry| !entry.is_disabled());
        let stop = enabled()
            .find(|entry| entry.focus_handle().is_focused(window))
            .or_else(|| enabled().find(|entry| entry.is_selected()))
            .or_else(|| enabled().next())
            .map(|entry| entry.focus_handle().clone());

        let changed = self.stop != stop;
        self.stop = stop;
        changed
    }
}

/// Move focus by `step` from the focused item, claiming the key press. Returns
/// the index of the entry that has focus now, or `None`, with the key left
/// alone, when no item of the group has focus or none is enabled.
pub(crate) fn move_focus<T: RovingEntry>(
    registry: &RovingRegistryRef<T>,
    step: Step,
    window: &mut Window,
    cx: &mut App,
) -> Option<usize> {
    let (target, focus_handle) = {
        let entries = &registry.borrow().entries;
        let current = entries
            .iter()
            .position(|entry| entry.focus_handle().is_focused(window))?;
        let target = step.target(current, entries.len(), |ix| !entries[ix].is_disabled())?;
        (target, entries[target].focus_handle().clone())
    };

    cx.stop_propagation();
    window.prevent_default();
    window.focus(&focus_handle, cx);
    if registry.borrow_mut().sync_tab_stop(window) {
        window.refresh();
    }
    Some(target)
}

/// Wraps a group so the items rendered while it lays out register with it.
pub(crate) struct RovingFocusScope<T> {
    /// `None` stands for a container that moves focus among the items itself:
    /// they join no group, and a group inside the container steps aside.
    registry: Option<RovingRegistryRef<T>>,
    inner: AnyElement,
}

impl<T: RovingEntry> RovingFocusScope<T> {
    pub(crate) fn new(registry: Option<RovingRegistryRef<T>>, inner: AnyElement) -> Self {
        Self { registry, inner }
    }
}

impl<T: RovingEntry> Element for RovingFocusScope<T> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if let Some(registry) = self.registry.as_ref() {
            registry.borrow_mut().entries.clear();
        }
        T::stack().with(|stack| stack.borrow_mut().push(self.registry.clone()));
        let layout_id = self.inner.request_layout(window, cx);
        T::stack().with(|stack| stack.borrow_mut().pop());
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(registry) = self.registry.as_ref()
            && registry.borrow_mut().sync_tab_stop(window)
        {
            // `window.refresh()` is ignored while drawing, so schedule the
            // follow-up refresh on the next frame for items to pick up the stop.
            window.on_next_frame(|window, _| window.refresh());
        }
        self.inner.prepaint(window, cx);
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
        self.inner.paint(window, cx);
    }
}
