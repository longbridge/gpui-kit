use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use gpui::{
    Anchor, AnyElement, App, Bounds, Context, DismissEvent, Element, ElementId, Entity,
    FocusHandle, Focusable, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    InteractiveElement, IntoElement, KeyBinding, LayoutId, LongPressEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Position, Style, StyleRefinement, Styled,
    Subscription, TouchPhase, Window, actions, anchored, deferred, div, point,
    prelude::FluentBuilder as _, px,
};

use crate::{
    beyond_window::extends_beyond_window, input::AnyInputState, menu::PopupMenu, root::WindowState,
    window_border::popup_must_avoid_shadow,
};

actions!(
    menu,
    [
        /// Open the context menu of the focused element, as a right click on it
        /// would. Bound to Shift+F10, the keyboard's way to a context menu on
        /// Windows and Linux, and in macOS's accessibility keyboard navigation.
        ShowContextMenu
    ]
);

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("shift-f10", ShowContextMenu, None)]);
}

/// Where a trigger is, as last painted, for the keyboard to open its menu.
///
/// The painted frame owns the trigger. A view keeps this handle in its own state, and the trigger's builder usually
/// captures that view: a strong handle here would keep the view alive after its window is gone.
pub(crate) type KeyboardTrigger = Rc<RefCell<Weak<Trigger>>>;

/// Open the menu of `trigger` from the keyboard at `at`, a window position inside it, as a right click there would.
/// Whether it had been painted, and so could be opened.
pub(crate) fn open_at_position(
    trigger: &KeyboardTrigger,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(trigger) = trigger.borrow().upgrade() else {
        return false;
    };
    open_menu(&trigger, at, window, cx);
    true
}

/// Open the menu of `trigger` from the keyboard, at its bottom start corner
/// (a pixel up, inside it: the trigger that holds the position draws the
/// menu). Whether it had been painted, and so could be opened.
pub(crate) fn open_from_keyboard(
    trigger: &KeyboardTrigger,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(trigger) = trigger.borrow().upgrade() else {
        return false;
    };
    let bounds = trigger.hitbox.bounds;
    // The menu's anchor corner is logical (`TopLeft` in LTR, `TopRight` in
    // RTL), so open it from the trigger's start corner and the menu grows in
    // the reading direction. The right edge is exclusive: stay a pixel inside.
    let x = if gpui_base::LayoutDirection::global(cx).is_rtl() {
        (bounds.right() - px(1.)).max(bounds.left())
    } else {
        bounds.left()
    };
    let at = point(x, (bounds.bottom() - px(1.)).max(bounds.top()));
    open_menu(&trigger, at, window, cx);
    true
}

/// A extension trait for adding a context menu to an element.
pub trait ContextMenuExt: InteractiveElement + ParentElement + Styled {
    /// Add a context menu to the element.
    ///
    /// This will changed the element to be `relative` positioned, and add a child `ContextMenu` element.
    /// Because the `ContextMenu` element is positioned `absolute`, it will not affect the layout of the parent element.
    ///
    /// The menu also opens from the keyboard ([`ShowContextMenu`], Shift+F10)
    /// while focus is on the element or inside it.
    #[track_caller]
    fn context_menu(
        mut self,
        f: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> ContextMenu<Self>
    where
        Self: Sized,
    {
        let keyboard = KeyboardTrigger::default();
        self.interactivity().on_action({
            let keyboard = keyboard.clone();
            move |_: &ShowContextMenu, window, cx| {
                if !open_from_keyboard(&keyboard, window, cx) {
                    cx.propagate();
                }
            }
        });
        // The ID must be stable across renders, otherwise the element state
        // (open menu) is lost on every re-render.
        let caller = std::panic::Location::caller();
        let id = self
            .interactivity()
            .element_id
            .clone()
            .map(|id| ElementId::Name(format!("context-menu-{:?}", id).into()))
            .unwrap_or_else(|| ElementId::CodeLocation(*caller));
        let mut menu = ContextMenu::new(id, self).menu(f);
        menu.keyboard = keyboard;
        menu
    }
}

impl<E: InteractiveElement + ParentElement + Styled> ContextMenuExt for E {}

/// A context menu that can be shown on right-click.
pub struct ContextMenu<E: ParentElement + Styled + Sized> {
    id: ElementId,
    element: Option<E>,
    menu: Option<Rc<MenuBuilder>>,
    // This is not in use, just for style refinement forwarding.
    _ignore_style: StyleRefinement,
    anchor: Anchor,
    occlude: bool,
    keyboard: KeyboardTrigger,
}

impl<E: ParentElement + Styled> ContextMenu<E> {
    /// Create a new context menu with the given ID.
    pub fn new(id: impl Into<ElementId>, element: E) -> Self {
        Self {
            id: id.into(),
            element: Some(element),
            menu: None,
            anchor: Anchor::TopLeft,
            occlude: false,
            _ignore_style: StyleRefinement::default(),
            keyboard: KeyboardTrigger::default(),
        }
    }

    /// Where this trigger is once painted, for the keyboard to open its
    /// menu from outside the element (a list's chosen row, say).
    pub(crate) fn keyboard_trigger(&self) -> KeyboardTrigger {
        self.keyboard.clone()
    }

    /// Whether the click outside the open menu only closes it, without reaching the
    /// UI below. Off by default.
    #[must_use]
    pub fn occlude(mut self, occlude: bool) -> Self {
        self.occlude = occlude;
        self
    }

    /// Build the context menu using the given builder function.
    #[must_use]
    fn menu<F>(mut self, builder: F) -> Self
    where
        F: Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    {
        self.menu = Some(Rc::new(builder));
        self
    }

    fn with_element_state<R>(
        &mut self,
        id: &GlobalElementId,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut Self, &mut ContextMenuState, &mut Window, &mut App) -> R,
    ) -> R {
        window.with_optional_element_state::<ContextMenuState, _>(
            Some(id),
            |element_state, window| {
                let mut element_state = element_state.unwrap().unwrap_or_default();
                let result = f(self, &mut element_state, window, cx);
                (result, Some(element_state))
            },
        )
    }
}

impl<E: ParentElement + Styled> ParentElement for ContextMenu<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        if let Some(element) = &mut self.element {
            element.extend(elements);
        }
    }
}

impl<E: ParentElement + Styled> Styled for ContextMenu<E> {
    fn style(&mut self) -> &mut StyleRefinement {
        if let Some(element) = &mut self.element {
            element.style()
        } else {
            &mut self._ignore_style
        }
    }
}

struct ContextMenuSharedState {
    menu_view: Option<Entity<PopupMenu>>,
    /// Kept while open so replacing the menu preserves its input's selection
    /// after the input has left the focused-input registry.
    selection_input: Option<AnyInputState>,
    open: bool,
    position: Point<Pixels>,
    /// Registered on this element's dispatch node every frame and never
    /// focused, so the menu can resolve its shortcut hints against the
    /// trigger's key contexts on the frame it opens: GPUI looks a handle up in
    /// the previously rendered frame, where the menu's own element is not yet.
    trigger_focus_handle: Option<FocusHandle>,
    _subscription: Option<Subscription>,
}

pub struct ContextMenuState {
    element: Option<AnyElement>,
    /// Whether this trigger draws the open menu this frame.
    ///
    /// Triggers without an `ElementId` fall back to their code location, so
    /// rows rendered from one call site share the element state and all see
    /// the menu as open. Only the trigger that was pressed draws it: stacked
    /// copies of one `PopupMenu` share an item's pending-click state, and the
    /// covered copies clear it on mouse up before the visible one fires.
    draws_menu: Rc<Cell<bool>>,
    shared_state: Rc<RefCell<ContextMenuSharedState>>,
}

impl Default for ContextMenuState {
    fn default() -> Self {
        Self {
            element: None,
            draws_menu: Rc::default(),
            shared_state: Rc::new(RefCell::new(ContextMenuSharedState {
                menu_view: None,
                selection_input: None,
                open: false,
                position: Default::default(),
                trigger_focus_handle: None,
                _subscription: None,
            })),
        }
    }
}

/// The deferred menu layer of one trigger.
///
/// Every trigger that shares the open state carries one, but only the trigger
/// whose bounds contain the press builds and lays out the menu, so an open
/// menu is rendered once per frame rather than once per row.
struct DeferredMenu {
    draws: Rc<Cell<bool>>,
    menu_view: Entity<PopupMenu>,
    position: Point<Pixels>,
    anchor: Anchor,
    occlude: bool,
    menu: Option<AnyElement>,
}

impl DeferredMenu {
    #[cfg(not(feature = "gpui-fast"))]
    fn build_menu(&self, window: &mut Window, cx: &App) -> AnyElement {
        deferred(anchored().child(self.scroll_blocker(window).child(self.menu(window, cx))))
            .with_priority(gpui_base::layer_priority(gpui_base::POPUP_PRIORITY))
            .into_any()
    }

    /// The menu is shown beyond the window, in a layer of its own; the scroll
    /// blocker stays over the window in another.
    #[cfg(feature = "gpui-fast")]
    fn build_menu(&self, window: &mut Window, cx: &App) -> AnyElement {
        use crate::beyond_window::ExtendBeyondWindow as _;

        div()
            .child(
                deferred(anchored().child(self.scroll_blocker(window)))
                    .with_priority(gpui_base::layer_priority(gpui_base::POPUP_PRIORITY)),
            )
            .child(
                deferred(self.menu(window, cx))
                    .with_priority(gpui_base::layer_priority(gpui_base::POPUP_PRIORITY))
                    .extend_beyond_window(cx),
            )
            .into_any_element()
    }

    fn menu(&self, window: &Window, cx: &App) -> AnyElement {
        const EDGE_MARGIN: Pixels = px(8.);

        if popup_must_avoid_shadow(extends_beyond_window(cx), window) {
            return gpui_base::Positioner::corner(self.anchor, self.position)
                .in_deferred()
                .margin(EDGE_MARGIN)
                .child(self.menu_view.clone())
                .into_any_element();
        }
        anchored()
            .position(self.position)
            .snap_to_window_with_margin(EDGE_MARGIN)
            .anchor(self.anchor)
            .child(self.menu_view.clone())
            .into_any_element()
    }

    /// Covers the window, so that what is behind the open menu does not
    /// scroll, nor take the closing click when `occlude` is set.
    fn scroll_blocker(&self, window: &Window) -> gpui::Div {
        div()
            .w(window.bounds().size.width)
            .h(window.bounds().size.height)
            .when(self.occlude, |this| this.occlude())
            .on_scroll(|_, _, cx| {
                cx.stop_propagation();
            })
    }
}

impl Element for DeferredMenu {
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
        // An empty absolute placeholder, where the menu's `anchored` root used
        // to sit, so the trigger's own layout is unchanged.
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ())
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
        if !self.draws.get() {
            return;
        }
        let mut menu = self.build_menu(window, cx);
        menu.prepaint_as_root(bounds.origin, window.viewport_size().into(), window, cx);
        self.menu = Some(menu);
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
        if let Some(menu) = &mut self.menu {
            menu.paint(window, cx);
        }
    }
}

impl<E: ParentElement + Styled + IntoElement + 'static> Element for ContextMenu<E> {
    type RequestLayoutState = ContextMenuState;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        // At the pointer, the menu opens toward the end edge.
        let anchor = gpui_base::logical_anchor(self.anchor, gpui_base::LayoutDirection::global(cx));

        self.with_element_state(
            id.unwrap(),
            window,
            cx,
            |this, state: &mut ContextMenuState, window, cx| {
                let (position, open) = {
                    let shared_state = state.shared_state.borrow();
                    (shared_state.position, shared_state.open)
                };
                state
                    .shared_state
                    .borrow_mut()
                    .trigger_focus_handle
                    .get_or_insert_with(|| cx.focus_handle());
                let menu_view = state.shared_state.borrow().menu_view.clone();
                let draws_menu = Rc::new(Cell::new(false));
                let menu_element = menu_view
                    .filter(|menu| open && !menu.read(cx).is_empty())
                    .map(|menu_view| DeferredMenu {
                        draws: draws_menu.clone(),
                        menu_view,
                        position,
                        anchor,
                        occlude: this.occlude,
                        menu: None,
                    });

                let mut element = this
                    .element
                    .take()
                    .expect("Element should exists.")
                    .children(menu_element)
                    .into_any_element();

                let layout_id = element.request_layout(window, cx);

                (
                    layout_id,
                    ContextMenuState {
                        element: Some(element),
                        draws_menu,
                        shared_state: state.shared_state.clone(),
                    },
                )
            },
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(trigger_focus) = request_layout
            .shared_state
            .borrow()
            .trigger_focus_handle
            .as_ref()
        {
            window.set_focus_handle(trigger_focus, cx);
        }
        let position = request_layout.shared_state.borrow().position;
        request_layout.draws_menu.set(bounds.contains(&position));
        if let Some(element) = &mut request_layout.element {
            element.prepaint(window, cx);
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let trigger = Rc::new(Trigger {
            shared_state: request_layout.shared_state.clone(),
            builder: self.menu.clone(),
            hitbox: hitbox.clone(),
            parent: PAINTING_TRIGGER.with(|current| current.borrow().clone()),
        });

        // A finger has no right button, so a long press opens the menu. This
        // listener goes in before the children paint, so an input inside the
        // trigger claims its long press first. Rich-text selection is handled
        // by the window layer, which runs later; yield over its text geometry.
        window.on_mouse_event({
            let trigger = trigger.clone();
            move |event: &LongPressEvent, phase, window, cx| {
                if phase.bubble()
                    && event.phase == TouchPhase::Started
                    && !window.default_prevented()
                    && trigger.hitbox.is_hovered(window)
                    && !gpui_base::TextSelection::is_selectable_at(event.start_position, window, cx)
                {
                    window.prevent_default();
                    open_menu(&trigger, event.start_position, window, cx);
                }
            }
        });

        // Register before child paint so bubbling reaches the innermost
        // trigger first, after its input has had a chance to take focus.
        window.on_mouse_event({
            let trigger = trigger.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble()
                    && event.button == MouseButton::Right
                    && trigger.hitbox.is_hovered(window)
                {
                    cx.stop_propagation();
                    open_menu(&trigger, event.position, window, cx);
                }
            }
        });

        *self.keyboard.borrow_mut() = Rc::downgrade(&trigger);

        // Triggers painted inside this one record it as their parent, so an
        // inner trigger with nothing to offer can hand the press outward.
        let parent = PAINTING_TRIGGER.with(|current| current.replace(Some(trigger)));
        if let Some(element) = &mut request_layout.element {
            element.paint(window, cx);
        }
        PAINTING_TRIGGER.with(|current| *current.borrow_mut() = parent);
    }
}

type MenuBuilder = dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu;

/// A context menu trigger as painted in the current frame.
pub(crate) struct Trigger {
    shared_state: Rc<RefCell<ContextMenuSharedState>>,
    builder: Option<Rc<MenuBuilder>>,
    hitbox: Hitbox,
    /// The trigger this one was painted inside, if any.
    parent: Option<Rc<Trigger>>,
}

thread_local! {
    /// The innermost trigger whose children are being painted.
    static PAINTING_TRIGGER: RefCell<Option<Rc<Trigger>>> = const { RefCell::new(None) };
}

/// Opens the menu of the innermost trigger with something to offer at
/// `position`, starting from `trigger`.
///
/// The innermost trigger stops the press so outer triggers never see it, but
/// its builder may return an empty menu (a `DataTable` or `Tree` without a
/// menu of its own does). The press then falls through to the enclosing
/// triggers under the pointer, innermost first.
fn open_menu(trigger: &Rc<Trigger>, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    // A managed tooltip on the trigger (a Kit `Button`'s, say) only hides on a
    // left press; the menu opening over it must not leave it up.
    if let Some(overlay) = WindowState::tooltip_overlay(window, cx) {
        overlay.update(cx, |overlay, cx| overlay.hide(cx));
    }

    let mut candidates = vec![trigger.clone()];
    let mut parent = trigger.parent.clone();
    while let Some(trigger) = parent {
        if trigger.hitbox.is_hovered(window) {
            candidates.push(trigger.clone());
        }
        parent = trigger.parent.clone();
    }

    // Capture the focused element to restore focus to on dismiss.
    // If focus is still on a previous menu, keep its captured focus.
    let previous_focus_handle = window.focused(cx).and_then(|focused| {
        candidates
            .iter()
            .find_map(|trigger| {
                let shared_state = trigger.shared_state.borrow();
                shared_state
                    .menu_view
                    .as_ref()
                    .filter(|menu| menu.read(cx).focus_handle == focused)
                    .map(|menu| menu.read(cx).previous_focus_handle.clone())
            })
            .unwrap_or(Some(focused))
    });

    // Retain the old menu's owner before clearing replacement state.
    let previous_selection_input = candidates.iter().find_map(|trigger| {
        let state = trigger.shared_state.borrow();
        let menu_focused = state.menu_view.as_ref().is_some_and(|menu| {
            let focus = menu.focus_handle(cx);
            focus.is_focused(window) || focus.contains_focused(window, cx)
        });
        state
            .selection_input
            .as_ref()
            .filter(|input| menu_focused || input.focus_handle(cx).is_focused(window))
            .cloned()
    });
    for trigger in &candidates {
        // Clear any existing menu view to allow immediate replacement.
        let mut shared_state = trigger.shared_state.borrow_mut();
        shared_state.menu_view = None;
        shared_state.selection_input = None;
        shared_state._subscription = None;
        shared_state.open = false;
    }

    // Use defer to build the menu in the next frame, avoiding race conditions
    window.defer(cx, {
        move |window, cx| {
            // Resolve after pointer dispatch: the inner input has
            // now taken focus and published its state, even if it
            // was unfocused in the last rendered frame.
            let selection_input =
                WindowState::try_update(window, cx, |state, _, _| state.focused_input.clone())
                    .flatten()
                    .filter(|input| input.focus_handle(cx).is_focused(window))
                    .or(previous_selection_input);
            // An empty menu is never drawn, so nothing would dismiss it and
            // hand focus back: skip it and leave focus where it is.
            let Some((shared_state, menu)) = candidates.into_iter().find_map(|trigger| {
                let builder = trigger.builder.clone()?;
                let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
                    builder(menu, window, cx)
                });
                (!menu.read(cx).is_empty()).then(|| (trigger.shared_state.clone(), menu))
            }) else {
                return;
            };
            {
                let mut shared_state = shared_state.borrow_mut();
                shared_state.position = position;
                shared_state.open = true;
            }
            let trigger_focus_handle = shared_state.borrow().trigger_focus_handle.clone();
            menu.update(cx, |menu, cx| {
                // Its checks are toggles, not a value to open on: keep the
                // first command in view.
                menu.set_opens_on_checked_item(false);
                menu.set_shown_in_popup();
                menu.set_trigger_focus(trigger_focus_handle, cx);
                menu.set_previous_focus(previous_focus_handle, cx);
            });

            // A menu on another element must not keep the last
            // focused input highlighted. An explicit action target
            // takes precedence over where the press landed.
            let selection_input = selection_input.filter(|input| {
                let Some(bounds) = input.input_bounds(cx) else {
                    return false;
                };
                match menu.read(cx).action_context.as_ref() {
                    Some(target) => target == &input.focus_handle(cx),
                    None => bounds.contains(&position),
                }
            });
            if let Some(input) = selection_input.as_ref() {
                input.set_selection_focus(Some(menu.focus_handle(cx)), cx);
            }

            // Focus before the menu's first frame, not while prepainting it:
            // a frame reports one focused accessibility node, and the element
            // that held focus may already have claimed it by then.
            menu.focus_handle(cx).focus(window, cx);

            // Set up the subscription for dismiss handling.
            // Hold a Weak here, not a strong clone: the closure
            // would otherwise close the cycle
            // `shared_state -> _subscription -> closure ->
            // shared_state`, so a menu left open when the window
            // closes leaks its PopupMenu entity.
            let _subscription = window.subscribe(&menu, cx, {
                let shared_state = Rc::downgrade(&shared_state);
                move |_, _: &DismissEvent, window, _cx| {
                    if let Some(shared_state) = shared_state.upgrade() {
                        let mut state = shared_state.borrow_mut();
                        state.open = false;
                        state.selection_input = None;
                        window.refresh();
                    }
                }
            });

            // Update the shared state with the built menu and subscription
            {
                let mut state = shared_state.borrow_mut();
                state.menu_view = Some(menu.clone());
                state.selection_input = selection_input;
                state._subscription = Some(_subscription);
                window.refresh();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::PopupMenuItem;
    use crate::theme::Theme;
    use gpui::{
        Context, FocusHandle, IntoElement, KeyBinding, Render, TestAppContext, VisualTestContext,
        actions, point, px,
    };
    use std::cell::Cell;

    actions!(context_menu_test, [RemoveTab, CopyText]);

    /// The regression shape: the action handler lives on the trigger's
    /// ancestor (like an action bar), which is NOT on the focus path while
    /// focus is in the content area.
    struct TestRoot {
        content_focus: FocusHandle,
        received: Rc<Cell<bool>>,
    }

    impl Render for TestRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let received = self.received.clone();
            div()
                .size_full()
                .child(
                    div()
                        .id("content")
                        .h(px(40.))
                        .track_focus(&self.content_focus),
                )
                .child(
                    div()
                        .id("action-bar")
                        .h(px(60.))
                        .on_action(move |_: &RemoveTab, _, _| received.set(true))
                        .child(
                            div()
                                .id("tab")
                                .size_full()
                                .context_menu(|menu, _, _| menu.menu("Close", Box::new(RemoveTab))),
                        ),
                )
        }
    }

    #[gpui::test]
    fn action_bubbles_from_trigger_and_focus_restores_on_dismiss(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Theme::default());
            super::super::popup_menu::init(cx);
        });

        let received = Rc::new(Cell::new(false));
        let (root, cx) = cx.add_window_view({
            let received = received.clone();
            move |window, cx| {
                let content_focus = cx.focus_handle();
                content_focus.focus(window, cx);
                TestRoot {
                    content_focus,
                    received,
                }
            }
        });
        let content_focus = root.read_with(cx, |root, _| root.content_focus.clone());
        let cx: &mut VisualTestContext = cx;
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });

        // Right-click inside the tab to open the context menu.
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Right,
            position: point(px(50.), px(70.)),
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        });
        // The menu entity is built and focused in a deferred callback, then
        // rendered on the next draw.
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });

        // Select "Close" and confirm. Keyboard confirm and mouse click share
        // the same `confirm` path in `PopupMenu`.
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();

        // The action must reach the handler on the trigger's ancestor chain,
        // even though the action bar was never on the focus path.
        assert!(received.get());
        // And dismiss must restore focus to where it was before the menu
        // opened, keeping the dangling-focus fix (#2614).
        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&content_focus));
        });
    }

    /// Focus inside a trigger: Shift+F10 opens its menu, as a right click
    /// would, so a keyboard user reaches what the menu offers.
    struct KeyboardRoot {
        field: FocusHandle,
        received: Rc<Cell<bool>>,
    }

    impl Render for KeyboardRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let received = self.received.clone();
            div()
                .size_full()
                .on_action(move |_: &RemoveTab, _, _| received.set(true))
                .child(
                    div()
                        .id("tab")
                        .w(px(100.))
                        .h(px(30.))
                        .context_menu(|menu, _, _| menu.menu("Close", Box::new(RemoveTab)))
                        .child(div().id("field").size_full().track_focus(&self.field)),
                )
        }
    }

    #[gpui::test]
    fn shift_f10_opens_the_menu_of_the_focused_element(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let received = Rc::new(Cell::new(false));
        let (_, cx) = cx.add_window_view({
            let received = received.clone();
            move |window, cx| {
                let field = cx.focus_handle();
                field.focus(window, cx);
                KeyboardRoot { field, received }
            }
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        cx.simulate_keystrokes("shift-f10");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();

        assert!(
            received.get(),
            "Shift+F10 must open the menu, and its item run"
        );
    }

    const CONTEXT: &str = "context_menu_test";

    /// The story shape: nothing is focused, the key binding lives in the key
    /// context of the trigger's ancestor, and other content outside that
    /// context paints after the trigger.
    struct UnfocusedRoot {
        frames: Rc<Cell<usize>>,
    }

    impl Render for UnfocusedRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.frames.set(self.frames.get() + 1);
            div()
                .size_full()
                .child(
                    div()
                        .key_context(CONTEXT)
                        .on_action(|_: &CopyText, _, _| {})
                        .child(
                            div()
                                .id("tab")
                                .w(px(100.))
                                .h(px(30.))
                                .context_menu(|menu, _, _| menu.menu("Copy", Box::new(CopyText))),
                        ),
                )
                .child(div().child("Status"))
        }
    }

    /// The issue shape (#3134): rows rendered from one call site without an
    /// `ElementId` share the context menu's element state.
    struct RowsRoot {
        clicked: Rc<Cell<usize>>,
    }

    impl Render for RowsRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children((0..3).map(|_| {
                let clicked = self.clicked.clone();
                div()
                    .w(px(100.))
                    .h(px(30.))
                    .context_menu(move |menu, _, _| {
                        let clicked = clicked.clone();
                        menu.item(
                            PopupMenuItem::new("Favorite")
                                .on_click(move |_, _, _| clicked.set(clicked.get() + 1)),
                        )
                    })
            }))
        }
    }

    #[gpui::test]
    fn item_click_fires_once_from_rows_without_an_id(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let clicked = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let clicked = clicked.clone();
            move |_, _| RowsRoot { clicked }
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // Right-click the second row; the menu opens at the press position.
        let press = point(px(10.), px(40.));
        cx.simulate_mouse_down(press, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(press, MouseButton::Right, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // Click the first item, which sits inside the menu's content padding.
        let item = point(press.x + px(30.), press.y + px(17.));
        cx.simulate_mouse_move(item, None, Default::default());
        cx.simulate_click(item, Default::default());
        cx.run_until_parked();

        assert_eq!(
            clicked.get(),
            1,
            "the item's on_click must fire exactly once"
        );
    }

    /// Opening a context menu and closing the window without dismissing the
    /// menu must release the `PopupMenu` entity (#3223): the dismiss
    /// subscription used to capture a strong `Rc` clone of `shared_state`,
    /// and the app-global listener registry kept that clone alive even after
    /// the window (and its element state) was gone, so the menu entity
    /// survived the window. The subscription now holds a `Weak` instead.
    #[gpui::test]
    fn open_without_dismiss_releases_the_menu_entity(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let before = cx.update(|cx| cx.leak_detector_snapshot());

        {
            let (_, cx) = cx.add_window_view(|_, _| RowsRoot {
                clicked: Rc::new(Cell::new(0)),
            });
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });

            // Right-click the first row; the menu opens and is left open.
            let press = point(px(10.), px(10.));
            cx.simulate_mouse_down(press, MouseButton::Right, Default::default());
            cx.simulate_mouse_up(press, MouseButton::Right, Default::default());
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });

            // Close the window without dismissing the menu.
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
        }

        // The app itself is still alive here, so the global listener registry
        // (which held the subscription's strong `Rc` clone) is too: any entity
        // leaked by the old cycle is still reachable and detected.
        cx.update(|cx| cx.assert_no_new_leaks(&before));
    }

    /// Records whether the content held focus as each frame began.
    struct FocusRecordingRoot {
        content_focus: FocusHandle,
        content_focused_at_render: Rc<Cell<bool>>,
    }

    impl Render for FocusRecordingRoot {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.content_focused_at_render
                .set(self.content_focus.is_focused(window));
            div()
                .size_full()
                .child(
                    div()
                        .id("content")
                        .h(px(40.))
                        .track_focus(&self.content_focus),
                )
                .child(
                    div()
                        .id("tab")
                        .h(px(60.))
                        .context_menu(|menu, _, _| menu.menu("Close", Box::new(RemoveTab))),
                )
        }
    }

    /// The issue shape (#3364): a frame reports one focused accessibility
    /// node, claimed in prepaint by whichever focused element comes first.
    /// Moving focus to the menu while prepainting it let the previous focus
    /// claim the frame first, which aborts debug builds.
    #[gpui::test]
    fn menu_takes_focus_before_its_first_frame(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let content_focused_at_render = Rc::new(Cell::new(false));
        let (root, cx) = cx.add_window_view({
            let content_focused_at_render = content_focused_at_render.clone();
            move |window, cx| {
                let content_focus = cx.focus_handle();
                content_focus.focus(window, cx);
                FocusRecordingRoot {
                    content_focus,
                    content_focused_at_render,
                }
            }
        });
        let content_focus = root.read_with(cx, |root, _| root.content_focus.clone());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert!(content_focused_at_render.get());

        cx.simulate_mouse_down(
            point(px(50.), px(70.)),
            MouseButton::Right,
            Default::default(),
        );

        assert!(
            !content_focused_at_render.get(),
            "focus must leave the content before the frame that draws the menu"
        );
        cx.update(|window, cx| {
            let focused = window.focused(cx);
            assert!(focused.is_some() && focused.as_ref() != Some(&content_focus));
        });
    }

    /// Focus in the content, beside a trigger whose builder has nothing to
    /// offer.
    struct EmptyMenuRoot {
        content_focus: FocusHandle,
    }

    impl Render for EmptyMenuRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(
                    div()
                        .id("content")
                        .h(px(40.))
                        .track_focus(&self.content_focus),
                )
                .child(div().id("tab").h(px(60.)).context_menu(|menu, _, _| menu))
        }
    }

    /// A builder may have nothing to offer where the press landed. The empty
    /// menu is never drawn, so nothing would dismiss it and hand focus back:
    /// it must not take focus, or actions dispatched through focus have
    /// nowhere to go until something else is focused.
    #[gpui::test]
    fn an_empty_menu_leaves_focus_where_it_was(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let (root, cx) = cx.add_window_view(|window, cx| {
            let content_focus = cx.focus_handle();
            content_focus.focus(window, cx);
            EmptyMenuRoot { content_focus }
        });
        let content_focus = root.read_with(cx, |root, _| root.content_focus.clone());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let press = point(px(50.), px(70.));
        cx.simulate_mouse_down(press, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(press, MouseButton::Right, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(window.focused(cx).as_ref(), Some(&content_focus));
        });
    }

    #[gpui::test]
    fn shortcut_hint_is_painted_on_the_frame_the_menu_opens(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.bind_keys([KeyBinding::new("ctrl-c", CopyText, Some(CONTEXT))]);
        });
        let frames = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let frames = frames.clone();
            move |_, _| UnfocusedRoot { frames }
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.focused(cx).is_none());
        });
        let frames_before_open = frames.get();

        // Right-click inside the tab; the menu is built in a deferred callback
        // and drawn on the frame that follows.
        cx.simulate_mouse_down(
            point(px(10.), px(10.)),
            MouseButton::Right,
            Default::default(),
        );

        assert_eq!(
            frames.get(),
            frames_before_open + 1,
            "the press must be followed by exactly one frame for this to test the first one"
        );
        assert!(
            cx.debug_bounds("kbd:ctrl-c").is_some(),
            "the shortcut hint must be painted on the same frame as its item"
        );
    }

    /// A button below an open menu, to see whether the click that closes the
    /// menu also reaches it.
    struct ClickBelowRoot {
        occlude: bool,
        clicked: Rc<Cell<bool>>,
    }

    impl Render for ClickBelowRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicked = self.clicked.clone();
            div()
                .size_full()
                .child(
                    div()
                        .id("trigger")
                        .h(px(30.))
                        .context_menu(|menu, _, _| menu.menu("Close", Box::new(RemoveTab)))
                        .occlude(self.occlude),
                )
                .child(
                    div()
                        .id("below")
                        .h(px(100.))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| clicked.set(true)),
                )
        }
    }

    /// Opens the menu with a right click, clicks the button below it, and
    /// tells whether that click reached the button.
    fn click_below_open_menu(occlude: bool, cx: &mut TestAppContext) -> bool {
        cx.update(|cx| {
            cx.set_global(Theme::default());
            super::super::popup_menu::init(cx);
        });
        let clicked = Rc::new(Cell::new(false));
        let (_, cx) = cx.add_window_view({
            let clicked = clicked.clone();
            move |_, _| ClickBelowRoot { occlude, clicked }
        });
        let cx: &mut VisualTestContext = cx;
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });

        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Right,
            position: point(px(50.), px(15.)),
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });

        cx.simulate_click(point(px(50.), px(100.)), Default::default());
        cx.run_until_parked();
        clicked.get()
    }

    #[gpui::test]
    fn occlude_keeps_the_click_that_closes_the_menu_from_reaching_the_ui_below(
        cx: &mut TestAppContext,
    ) {
        assert!(!click_below_open_menu(true, cx));
    }

    #[gpui::test]
    fn without_occlude_the_click_that_closes_the_menu_reaches_the_ui_below(
        cx: &mut TestAppContext,
    ) {
        assert!(click_below_open_menu(false, cx));
    }

    use gpui::AppContext as _;
    const TOOLTIP_MARK: u32 = 0x7a135e;

    /// A trigger with a managed tooltip (as a Kit `Button` has) that also opens a context menu.
    struct ManagedTrigger;

    impl Render for ManagedTrigger {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use crate::tooltip::ManagedTooltipExt as _;
            div().size_full().child(
                div()
                    .id("trigger")
                    .w(px(200.))
                    .h(px(40.))
                    .managed_tooltip(|_, cx| {
                        cx.new(|_| crate::tooltip::Tooltip::new("Tip").bg(gpui::rgb(TOOLTIP_MARK)))
                            .into()
                    })
                    .context_menu(|menu, _, _| menu.label("Item")),
            )
        }
    }

    fn tooltip_painted(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            _ = window.draw(cx);
            let mark: gpui::Background = gpui::rgb(TOOLTIP_MARK).into();
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.background == mark)
        })
    }

    fn wait(cx: &mut VisualTestContext) {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn opening_the_menu_hides_the_triggers_managed_tooltip(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_reduce_motion(true);
        });
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), move |window, cx| {
                let view = cx.new(|_| ManagedTrigger);
                cx.new(|cx| crate::Root::new(view, window, cx))
            })
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        _ = tooltip_painted(cx);

        let at = point(px(50.), px(20.));
        cx.simulate_mouse_move(at, None, Default::default());
        _ = tooltip_painted(cx);
        wait(cx);
        assert!(tooltip_painted(cx), "the tooltip shows after its delay");

        cx.simulate_mouse_down(at, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Default::default());
        cx.run_until_parked();
        assert!(!tooltip_painted(cx), "opening the menu hides the tooltip");
        wait(cx);
        assert!(
            !tooltip_painted(cx),
            "and it stays hidden while the menu is open"
        );
    }

    /// A keyboard-opened context menu hangs from the trigger's start corner.
    /// The anchor corner is logical, so in RTL the menu must open from the
    /// trigger's right edge; from the left edge it opens outside the trigger.
    #[gpui::test]
    fn shift_f10_opens_the_menu_from_the_triggers_start_corner_in_rtl(cx: &mut TestAppContext) {
        use gpui_base::{LayoutDirection, TestSupportExt as _, test_support::find};

        struct StartCornerRoot {
            field: FocusHandle,
        }

        impl Render for StartCornerRoot {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().p(px(200.)).child(
                    div()
                        .id("tab")
                        .test_support()
                        .w(px(100.))
                        .h(px(30.))
                        .context_menu(|menu, _, _| menu.menu("Close", Box::new(RemoveTab)))
                        .child(div().id("field").size_full().track_focus(&self.field)),
                )
            }
        }

        cx.update(crate::init);
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            cx.update(|cx| direction.set_global(cx));
            let (_, cx) = cx.add_window_view(|window, cx| {
                let field = cx.focus_handle();
                field.focus(window, cx);
                StartCornerRoot { field }
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));

            cx.simulate_keystrokes("shift-f10");
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));

            cx.update(|window, _| {
                let trigger = find(window, &[], &"tab".into())
                    .expect("the trigger")
                    .bounds();
                let menu = find(window, &[], &"popup-menu".into())
                    .expect("Shift+F10 must open the menu")
                    .bounds();
                // The menu's anchor corner is its top start corner: the left
                // edge in LTR, the right edge (one pixel inside) in RTL.
                let (menu_start, trigger_start) = if direction.is_rtl() {
                    (menu.right(), trigger.right() - px(1.))
                } else {
                    (menu.left(), trigger.left())
                };
                assert_eq!(
                    menu_start, trigger_start,
                    "{direction:?}: the menu {menu:?} must open at the trigger's start edge {trigger:?}"
                );
            });
        }
    }

    /// The shadow of a client-decorated window takes no pointer input, so a
    /// menu opened by the window's corner has to stay inside the visible frame.
    #[gpui::test]
    fn the_menu_stays_off_the_window_shadow(cx: &mut TestAppContext) {
        use gpui_base::test_support::{find, find_all};

        const SHADOW: Pixels = px(20.);

        struct FullWindowTrigger;

        impl Render for FullWindowTrigger {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(
                        div()
                            .id("trigger")
                            .size_full()
                            .context_menu(|menu, window, cx| {
                                // Last, so that the pointer does not open it.
                                menu.menu("Close", Box::new(RemoveTab))
                                    .menu("Close", Box::new(RemoveTab))
                                    .submenu("More", window, cx, |menu, _, _| {
                                        menu.menu("Close", Box::new(RemoveTab))
                                    })
                            }),
                    )
            }
        }

        cx.update(|cx| {
            crate::init(cx);
            gpui_base::set_popups_beyond_window(false, cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| FullWindowTrigger);
        let handle = cx.update(|window, _| {
            window.set_client_inset(SHADOW);
            window.window_handle()
        });
        cx.simulate_window_decorations_change(
            handle,
            gpui::Decorations::Client {
                tiling: gpui::Tiling::default(),
            },
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let menu_at = |position: Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_down(position, MouseButton::Right, gpui::Modifiers::default());
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                find(window, &[], &"popup-menu".into())
                    .expect("the right click must open the menu")
                    .bounds()
            })
        };

        // Find the menu's size, then open it where its bottom edge would land on
        // the shadow without crossing the window's outer edge.
        let size = menu_at(point(px(100.), px(100.)), cx).size;
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let viewport = cx.update(|window, _| window.viewport_size());
        let position = point(
            viewport.width - size.width - px(2.),
            viewport.height - size.height - px(2.),
        );
        let menu = menu_at(position, cx);
        assert!(
            menu.right() <= viewport.width - SHADOW && menu.bottom() <= viewport.height - SHADOW,
            "the menu {menu:?} must stay off the shadow of a {viewport:?} window"
        );

        // The menu and its submenu are in a `deferred`, so the `Positioner`
        // that keeps them off the shadow adds no id.
        cx.simulate_keystrokes("up right");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let menus = find_all(window, &[], &"popup-menu".into());
            assert_eq!(menus.len(), 2, "the submenu is open");
            for menu in menus {
                let path = format!("{:?}", menu.path());
                assert!(!path.contains("Positioner"), "{path}");
            }
        });
    }
}
