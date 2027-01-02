use crate::{
    ActiveTheme, ElementExt, Placement,
    dialog::{ANIMATION_DURATION, DefaultAction, Dialog, DialogId, DialogMotion},
    input::AnyInputState,
    native_menu::FallbackMenuOverlay,
    notification::{Notification, NotificationList},
    sheet::Sheet,
    tooltip::tooltip_renderer,
    touch_selection::WindowTouchSelectionOverlay,
    window_border,
};
use gpui::{
    App, AppContext, Bounds, Context, DefiniteLength, DispatchPhase, ElementId, Entity,
    FocusHandle, GlobalElementId, InteractiveElement, IntoElement, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, Pixels, Render, RenderOnce, Styled, Subscription, WeakEntity,
    WeakFocusHandle, Window, canvas, deferred, div, prelude::FluentBuilder as _,
};
use gpui_base::{TextSelection, TextSelectionScopeId, motion::Presence};
use std::{any::TypeId, cell::Cell, rc::Rc};

pub(crate) fn init(cx: &mut App) {
    gpui_base::Root::register_plugin::<WindowStateHost>(cx, WindowStateHost::new);
}

/// The root plugin that hosts [`WindowState`].
///
/// Root updates each plugin entity on every render to run its hooks, and
/// GPUI Fast counts each update as a change to the entity, even when nothing
/// in it changed. Views read the window state while they render (whether a
/// dialog is open, which input is focused), so if the plugin were the window
/// state itself, any refresh under Root would render them again in full.
/// The host is what Root updates; it only reads the window state.
///
/// For the same reason the window state is found through [`WindowStates`],
/// not through the host: reading the host would make a view depend on it.
struct WindowStateHost {
    state: Entity<WindowState>,
    _observe: Subscription,
    _release: Subscription,
}

impl WindowStateHost {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| WindowState::new(window, cx));
        // Root renders again when its plugin notifies: keep that for changes
        // to the window state, such as a dialog changing the selection scope.
        let _observe = cx.observe(&state, |_, _, cx| cx.notify());
        let window_id = window.window_handle().window_id();
        cx.default_global::<WindowStates>()
            .0
            .insert(window_id, state.downgrade());
        // A window whose root is replaced builds the new host before the old
        // one is released: remove the entry only while it is still this
        // host's own, or the new root is left without its window state.
        let _release = cx.on_release(move |this, cx| {
            if cx.has_global::<WindowStates>() {
                let states = &mut cx.global_mut::<WindowStates>().0;
                if states
                    .get(&window_id)
                    .is_some_and(|state| state.entity_id() == this.state.entity_id())
                {
                    states.remove(&window_id);
                }
            }
        });
        Self {
            state,
            _observe,
            _release,
        }
    }
}

/// The window state of each open window.
///
/// Changes only as windows open and close, so a view that reads it while it
/// renders is not built again for anything else.
#[derive(Default)]
struct WindowStates(std::collections::HashMap<gpui::WindowId, WeakEntity<WindowState>>);

impl gpui::Global for WindowStates {}

impl Render for WindowStateHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.state.clone()
    }
}

/// Held by a tooltip trigger's element state. The entity is created on hover,
/// and its release tells [`WindowState`] that the trigger is gone.
pub(crate) type TooltipTriggerLifetime = std::cell::RefCell<Option<Entity<()>>>;

/// Component-owned window state and presentation; Base owns the actual root.
pub(crate) struct WindowState {
    pub(crate) active_sheet: Option<ActiveSheet>,
    pub(crate) active_dialogs: Vec<ActiveDialog>,
    pub(super) focused_input: Option<AnyInputState>,
    pub notification: Entity<NotificationList>,
    pub(crate) tooltip_overlay: Entity<gpui_base::TooltipOverlay>,
    tooltip_hovered_trigger: Option<GlobalElementId>,
    /// Bounds of the hovered trigger, for Escape to keep its tooltip
    /// dismissed as a press does.
    tooltip_hovered_bounds: Option<Bounds<Pixels>>,
    /// Hides the tooltip when the hovered trigger's element state is dropped.
    tooltip_trigger_released: Option<Subscription>,
    /// Bounds of the tooltip trigger last pressed, whose tooltip stays
    /// dismissed until the pointer moves outside them.
    tooltip_pressed_trigger: Option<Bounds<Pixels>>,
    pub(crate) native_menu_overlay: Entity<FallbackMenuOverlay>,
    touch_selection_overlay: Entity<WindowTouchSelectionOverlay>,
    sheet_size: Option<DefiniteLength>,
    pending_focus_restore: Option<WeakFocusHandle>,
    /// Source of stable dialog identities, including their rendered subtrees.
    next_dialog_id: usize,
    _focus_lost: Subscription,
    _escape: Subscription,
}

#[derive(Clone)]
pub(crate) struct ActiveSheet {
    focus_handle: FocusHandle,
    /// The previous focused handle before opening the Sheet.
    previous_focused_handle: Option<WeakFocusHandle>,
    placement: Placement,
    selection_scope: TextSelectionScopeId,
    builder: Rc<dyn Fn(Sheet, &mut Window, &mut App) -> Sheet + 'static>,
}

#[derive(Clone)]
pub(crate) struct ActiveDialog {
    /// Stable for the dialog's lifetime, independently of its stack position.
    id: usize,
    focus_handle: FocusHandle,
    /// The previous focused handle before opening the Dialog.
    previous_focused_handle: Option<WeakFocusHandle>,
    selection_scope: TextSelectionScopeId,
    builder: Rc<dyn Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static>,
    /// Whether closing plays an exit transition, refreshed on every render.
    ///
    /// `DialogEntrance::None`, reduced motion, and a zero theme duration all
    /// close in a single frame.
    exit_enabled: Rc<Cell<bool>>,
    /// Set until the first frame that shows the dialog has been drawn and
    /// focus has moved from the dialog container to its first tab stop. The
    /// dialog cannot be confirmed before that.
    initial_focus_pending: Rc<Cell<bool>>,
    default_action: DefaultAction,
    /// Retained after closing until its exit transition finishes.
    pub(crate) closing: bool,
}

#[cfg(test)]
impl ActiveSheet {
    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }
}

impl ActiveDialog {
    pub(crate) fn new(
        id: usize,
        focus_handle: FocusHandle,
        previous_focused_handle: Option<WeakFocusHandle>,
        selection_scope: TextSelectionScopeId,
        default_action: DefaultAction,
        builder: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
    ) -> Self {
        Self {
            id,
            focus_handle,
            previous_focused_handle,
            selection_scope,
            builder: Rc::new(builder),
            exit_enabled: Rc::new(Cell::new(false)),
            initial_focus_pending: Rc::new(Cell::new(true)),
            default_action,
            closing: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }
}

/// Keys one dialog's shared entrance and exit transition.
fn dialog_presence_id(id: usize) -> ElementId {
    ElementId::NamedInteger("dialog-presence".into(), id as u64)
}

impl WindowState {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            active_sheet: None,
            active_dialogs: Vec::new(),
            focused_input: None,
            notification: cx.new(|cx| NotificationList::new(window, cx)),
            tooltip_overlay: cx
                .new(|_| gpui_base::TooltipOverlay::new().render_with(tooltip_renderer())),
            tooltip_hovered_trigger: None,
            tooltip_hovered_bounds: None,
            tooltip_trigger_released: None,
            tooltip_pressed_trigger: None,
            native_menu_overlay: cx.new(|_| FallbackMenuOverlay::new()),
            touch_selection_overlay: cx.new(|cx| WindowTouchSelectionOverlay::new(window, cx)),
            sheet_size: None,
            pending_focus_restore: None,
            next_dialog_id: 0,
            _focus_lost: cx.on_focus_lost(window, Self::restore_modal_focus),
            _escape: {
                let handle = window.window_handle();
                cx.observe_keystrokes(move |state, event, window, cx| {
                    let keystroke = &event.keystroke;
                    if window.window_handle() == handle
                        && keystroke.key == "escape"
                        && !keystroke.modifiers.modified()
                    {
                        state.dismiss_tooltip_from_keyboard(cx);
                    }
                })
            },
        }
    }

    /// Escape dismisses the tooltip, as WCAG asks of content shown on hover,
    /// and keeps the hovered trigger's tooltip away until the pointer leaves
    /// it, as a press does. The key still goes on to whatever handles it.
    fn dismiss_tooltip_from_keyboard(&mut self, cx: &mut Context<Self>) {
        if let Some(bounds) = self.tooltip_hovered_bounds {
            self.tooltip_pressed_trigger = Some(bounds);
        }
        self.tooltip_overlay
            .update(cx, |overlay, cx| overlay.hide(cx));
    }

    /// Keeps focus inside the topmost open dialog, or the open sheet when no
    /// dialog is open, when the focused element leaves the tree, such as a
    /// control removed by a section switch or a list that rebuilds its rows.
    ///
    /// Focus goes to the closest ancestor of the lost element that is still
    /// rendered inside that dialog or sheet, and otherwise to the dialog or
    /// sheet itself, so its key bindings, Escape among them, keep reaching it.
    ///
    /// A dialog closing through its exit transition clears focus on purpose
    /// and gives it back to its trigger when the transition ends, so focus is
    /// left alone while that restoration is pending.
    fn restore_modal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_focus_restore.is_some() {
            return;
        }
        let Some(container) = self.modal_focus_container() else {
            return;
        };
        let target = window
            .focus_lost_restore_target(cx)
            .filter(|target| container.contains(target, window))
            .unwrap_or_else(|| container.clone());
        window.focus(&target, cx);
        // GPUI does not redraw for focus moved by a focus-lost listener, so
        // the new focus would not show until something else redraws.
        window.defer(cx, |window, _| window.refresh());
    }

    /// The overlay that must hold focus: the topmost dialog that is not
    /// closing, or the open sheet when no dialog is open.
    fn modal_focus_container(&self) -> Option<&FocusHandle> {
        self.active_dialogs
            .iter()
            .rev()
            .find(|dialog| !dialog.closing)
            .map(|dialog| &dialog.focus_handle)
            .or_else(|| self.active_sheet.as_ref().map(|sheet| &sheet.focus_handle))
    }

    pub(crate) fn entity(window: &Window, cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<WindowStates>()?
            .0
            .get(&window.window_handle().window_id())?
            .upgrade()
    }

    fn allocate_text_selection_scope(&mut self) -> TextSelectionScopeId {
        TextSelectionScopeId::new()
    }

    pub(crate) fn active_text_selection_scope(&self) -> TextSelectionScopeId {
        self.active_dialogs
            .iter()
            .rev()
            .find(|dialog| !dialog.closing)
            .map(|dialog| dialog.selection_scope)
            .or_else(|| {
                self.active_sheet
                    .as_ref()
                    .map(|sheet| sheet.selection_scope)
            })
            .unwrap_or_default()
    }

    pub fn update<F, R>(window: &mut Window, cx: &mut App, f: F) -> R
    where
        F: FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> R,
    {
        let root = Self::entity(window, cx).expect(ROOT_MISSING);

        root.update(cx, |root, cx| f(root, window, cx))
    }

    pub(crate) fn try_read<'a>(window: &Window, cx: &'a App) -> Option<&'a Self> {
        Self::entity(window, cx).map(|root| root.read(cx))
    }

    pub(crate) fn try_update<F, R>(window: &mut Window, cx: &mut App, f: F) -> Option<R>
    where
        F: FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> R,
    {
        let root = Self::entity(window, cx)?;
        Some(root.update(cx, |root, cx| f(root, window, cx)))
    }

    pub fn read<'a>(window: &'a Window, cx: &'a App) -> &'a Self {
        Self::entity(window, cx).expect(ROOT_MISSING).read(cx)
    }

    fn notification_layer(
        root: &Entity<WindowState>,
        window: &Window,
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        let active_sheet_placement = root.read(cx).active_sheet.clone().map(|d| {
            crate::sheet::physical_placement(d.placement, gpui_base::LayoutDirection::global(cx))
        });

        let sheet_size = root.read(cx).sheet_size;
        let (mt, mr, mb, ml) = match active_sheet_placement {
            Some(Placement::Top) => (sheet_size, None, None, None),
            Some(Placement::Right) => (None, sheet_size, None, None),
            Some(Placement::Bottom) => (None, None, sheet_size, None),
            Some(Placement::Left) => (None, None, None, sheet_size),
            _ => (None, None, None, None),
        };

        // Defer the whole notification stack after every dialog and its
        // popups, including embedded Base forms.
        let priority = gpui_base::TOP_PRIORITY;
        // Keep toasts out from under the system bars and the on-screen keyboard.
        let safe_insets = window_border::window_safe_insets(window);

        Some(
            deferred(
                div()
                    .absolute()
                    .top(safe_insets.top)
                    .right(safe_insets.right)
                    .bottom(safe_insets.bottom)
                    .left(safe_insets.left)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .when_some(mt, |this, offset| this.mt(offset))
                            .when_some(mr, |this, offset| this.mr(offset))
                            .when_some(mb, |this, offset| this.mb(offset))
                            .when_some(ml, |this, offset| this.ml(offset))
                            .child(root.read(cx).notification.clone()),
                    ),
            )
            .with_priority(priority),
        )
    }

    fn sheet_layer(
        root: Entity<WindowState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<impl IntoElement + use<>> {
        if let Some(active_sheet) = root.read(cx).active_sheet.clone() {
            let mut sheet = Sheet::new(window, cx);
            sheet = (active_sheet.builder)(sheet, window, cx);
            sheet.focus_handle = active_sheet.focus_handle.clone();
            sheet.placement = crate::sheet::physical_placement(
                active_sheet.placement,
                gpui_base::LayoutDirection::global(cx),
            );
            sheet.selection_scope = active_sheet.selection_scope;

            let size = sheet.size;

            return Some(
                div()
                    .relative()
                    .child(sheet)
                    .on_prepaint(move |_, _, cx| root.update(cx, |r, _| r.sheet_size = Some(size))),
            );
        }

        None
    }

    fn dialog_layer(
        root: &Entity<WindowState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<impl IntoElement + use<>> {
        let active_dialogs = root.read(cx).active_dialogs.clone();

        if active_dialogs.is_empty() {
            return None;
        }

        let mut rendered: Vec<(usize, Dialog)> = Vec::with_capacity(active_dialogs.len());
        let mut stack_depth = 0;

        for (index, active_dialog) in active_dialogs.iter().enumerate() {
            let mut dialog = Dialog::new(cx);
            dialog = (active_dialog.builder)(dialog, window, cx);

            // Give the dialog the focus handle, because `dialog` is a temporary value, is not possible to
            // keep the focus handle in the dialog.
            //
            // So we keep the focus handle in the `active_dialog`, this is owned by the `WindowState`.
            dialog.focus_handle = active_dialog.focus_handle.clone();
            dialog.default_action = active_dialog.default_action.clone();
            dialog.initial_focus_pending = active_dialog.initial_focus_pending.clone();
            dialog.selection_scope = active_dialog.selection_scope;

            dialog.layer_ix = index;
            // A dialog that is leaving must not push the next one down.
            dialog.stack_depth = stack_depth;
            if !active_dialog.closing {
                stack_depth += 1;
            }
            dialog.id = active_dialog.id;

            // Refreshed every frame so closing decides in one step whether an
            // exit transition has to play at all.
            let exit_duration = dialog.exit_duration(cx);
            active_dialog.exit_enabled.set(!exit_duration.is_zero());

            let sample =
                Presence::new(dialog_presence_id(active_dialog.id), !active_dialog.closing)
                    .transition(dialog.motion_transition(cx))
                    .sample(window, cx);
            if active_dialog.closing && !sample.should_render() {
                Self::schedule_dialog_removal(root, active_dialog.id, window, cx);
                continue;
            }
            dialog.motion = Some(DialogMotion {
                visibility: sample.progress,
                closing: active_dialog.closing,
            });
            if !active_dialog.closing && active_dialog.initial_focus_pending.get() {
                Self::schedule_initial_focus(
                    active_dialog.focus_handle.clone(),
                    active_dialog.default_action.clone(),
                    active_dialog.initial_focus_pending.clone(),
                    window,
                    cx,
                );
            }

            rendered.push((index, dialog));
        }

        if rendered.is_empty() {
            return None;
        }

        // The overlay belongs to the newest dialog still open. With none left,
        // the newest closing dialog keeps the dim through its exit so the
        // backdrop fades with the surface instead of switching off at once.
        // A closing dialog below an open overlay never paints its own backdrop:
        // the constant dim beneath it hands over without a flash.
        let overlay_slot = rendered
            .iter()
            .enumerate()
            .filter(|(_, (index, dialog))| !active_dialogs[*index].closing && dialog.has_overlay())
            .map(|(slot, _)| slot)
            .next_back()
            .or_else(|| {
                rendered
                    .iter()
                    .rposition(|(_, dialog)| dialog.has_overlay())
            });
        if let Some(slot) = overlay_slot {
            rendered[slot].1.props.overlay_visible = true;
        }

        let closing_scopes: Vec<_> = active_dialogs
            .iter()
            .filter(|dialog| dialog.closing)
            .map(|dialog| dialog.focus_handle.clone())
            .collect();

        // Named so a test can assert the layer actually reached the screen. A
        // dialog that opens into a root which never renders this layer looks
        // exactly like one that does not open.
        Some(
            div()
                .debug_selector(|| "dialog-layer".to_string())
                .children(
                    rendered
                        .into_iter()
                        .map(|(_, dialog)| div().id(("dialog-instance", dialog.id)).child(dialog)),
                )
                .when(!closing_scopes.is_empty(), |layer| {
                    layer.on_prepaint(move |_, window, cx| {
                        // Skip every exiting scope, including when close-all
                        // leaves several old tab groups mounted at once.
                        let mut visited = Vec::new();
                        while closing_scopes
                            .iter()
                            .any(|scope| scope.contains_focused(window, cx))
                        {
                            let current = window.focused(cx);
                            if visited.contains(&current) {
                                window.blur(cx);
                                break;
                            }
                            visited.push(current);
                            if window.modifiers().shift {
                                window.focus_prev(cx);
                            } else {
                                window.focus_next(cx);
                            }
                        }
                    })
                }),
        )
    }

    /// Moves focus into a newly opened dialog once its first frame is drawn.
    ///
    /// `open_dialog` can only focus the container: the controls inside do not
    /// exist until the builder runs and the tab order is painted. When the
    /// container still holds focus after that frame, focus moves to its first
    /// tab stop. A control the application focused itself, while opening or
    /// while building the dialog, keeps focus.
    ///
    /// When that first tab stop is in the footer, focus moves on to the default
    /// action, so Enter confirms instead of running whatever comes first there.
    fn schedule_initial_focus(
        container: FocusHandle,
        default_action: DefaultAction,
        pending: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.defer(cx, move |window, cx| {
            pending.set(false);
            if !container.is_focused(window) {
                return;
            }
            // The container comes before its children in the tab order, so the
            // next stop is normally its first control. Walk on in case a
            // `tab_index` puts something outside first, and stay on the
            // container when nothing inside is reachable.
            let mut visited = Vec::new();
            window.focus_next(cx);
            while !container.contains_focused(window, cx) {
                let focused = window.focused(cx);
                if visited.contains(&focused) {
                    container.focus(window, cx);
                    break;
                }
                visited.push(focused);
                window.focus_next(cx);
            }
            if !container.is_focused(window) {
                default_action.focus_from_first_control(window, cx);
            }
        });
    }

    /// Unmounts a dialog once its exit transition has finished.
    ///
    /// The removal is deferred because the layer runs while the window state
    /// that owns the dialog is rendering, and removing it mid-render would
    /// update an entity that is still on the stack.
    fn schedule_dialog_removal(
        root: &Entity<WindowState>,
        dialog_id: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        let root = root.clone();
        window.defer(cx, move |_, cx| {
            root.update(cx, |state, cx| {
                let before = state.active_dialogs.len();
                state
                    .active_dialogs
                    .retain(|dialog| !(dialog.closing && dialog.id == dialog_id));
                if state.active_dialogs.len() != before {
                    cx.notify();
                }
            });
        });
    }

    pub fn open_dialog<F>(
        &mut self,
        build: F,
        window: &mut Window,
        cx: &mut Context<'_, WindowState>,
    ) -> DialogId
    where
        F: Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
    {
        let mut previous_focused_handle = window.focused(cx).map(|h| h.downgrade());

        // Use pending focus restore if available to maintain correct focus chain
        // when a new dialog is opened immediately after closing another dialog.
        if let Some(pending_handle) = self.pending_focus_restore.take() {
            previous_focused_handle = Some(pending_handle);
        }

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let id = self.next_dialog_id;
        self.next_dialog_id += 1;
        let selection_scope = self.allocate_text_selection_scope();
        self.active_dialogs.push(ActiveDialog::new(
            id,
            focus_handle,
            previous_focused_handle,
            selection_scope,
            DefaultAction::new(cx),
            build,
        ));
        // Opening a modal confines selection to it; drop any background
        // selection so it cannot linger (or be copied) under the modal.
        gpui_base::TextSelection::clear(window, cx);
        cx.notify();
        DialogId(window.window_handle().window_id(), id)
    }

    /// Closes the newest dialog that is not already closing.
    ///
    /// A dialog with an exit transition stays in `active_dialogs`, marked
    /// `closing`, until [`WindowState::dialog_layer`] unmounts it once the
    /// transition ends. Without one, it is removed as before.
    fn close_dialog_internal(&mut self, window: &mut Window, cx: &mut App) -> Option<FocusHandle> {
        self.focused_input = None;

        let ix = self
            .active_dialogs
            .iter()
            .rposition(|dialog| !dialog.closing)?;
        self.close_dialog_at(ix, window, cx)
    }

    /// Starts closing the dialog at stack index `ix` (exit transition or immediate removal)
    /// and returns the focus it was opened from, if still alive. Shared by the top-dialog
    /// close and [`WindowState::close_dialog_by_id`]; neither touches focus itself.
    fn close_dialog_at(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<FocusHandle> {
        let previous_focused_handle = self.active_dialogs[ix]
            .previous_focused_handle
            .clone()
            .and_then(|handle| handle.upgrade());

        if self.active_dialogs[ix].exit_enabled.get() {
            Self::begin_dialog_exit(&mut self.active_dialogs[ix], window, cx);
        } else {
            self.active_dialogs.remove(ix);
        }

        previous_focused_handle
    }

    fn begin_dialog_exit(dialog: &mut ActiveDialog, window: &mut Window, cx: &mut App) {
        if dialog.closing {
            return;
        }
        dialog.closing = true;
        // Do not leave the input handler active during deferred focus restoration.
        if dialog.focus_handle.contains_focused(window, cx) {
            window.blur(cx);
        }
    }

    pub fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<'_, WindowState>) {
        if let Some(handle) = self.close_dialog_internal(window, cx) {
            window.focus(&handle, cx);
        }
        gpui_base::TextSelection::clear(window, cx);
        cx.notify();
    }

    /// The newest dialog that is not already closing. `window_id` is the window this state belongs to.
    pub(crate) fn active_dialog(&self, window_id: gpui::WindowId) -> Option<DialogId> {
        let dialog = self.active_dialogs.iter().rfind(|dialog| !dialog.closing)?;
        Some(DialogId(window_id, dialog.id))
    }

    /// Closes the dialog `id` returned by [`WindowState::open_dialog`]. Does nothing
    /// when that dialog is already closed or closing.
    ///
    /// A top dialog closes exactly like [`WindowState::close_dialog`]. A buried one
    /// leaves focus where it is (the user may be typing in a dialog above it), and
    /// the dialog directly above inherits its `previous_focused_handle`, so the
    /// focus chain stays valid when that dialog closes later.
    pub fn close_dialog_by_id(
        &mut self,
        id: DialogId,
        window: &mut Window,
        cx: &mut Context<'_, WindowState>,
    ) {
        let DialogId(window_id, index) = id;
        if window_id != window.window_handle().window_id() {
            return;
        }
        let Some(ix) = self
            .active_dialogs
            .iter()
            .position(|dialog| !dialog.closing && dialog.id == index)
        else {
            return;
        };
        let top = self
            .active_dialogs
            .iter()
            .rposition(|dialog| !dialog.closing);
        if top == Some(ix) {
            self.close_dialog(window, cx);
            return;
        }

        let previous_focused_handle = self.active_dialogs[ix].previous_focused_handle.clone();
        if let Some(above) = self.active_dialogs[ix + 1..]
            .iter_mut()
            .find(|dialog| !dialog.closing)
        {
            above.previous_focused_handle = previous_focused_handle;
        }
        self.close_dialog_at(ix, window, cx);
        cx.notify();
    }

    pub(crate) fn defer_close_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, WindowState>,
    ) {
        if let Some(handle) = self.close_dialog_internal(window, cx) {
            // The dialog left behind for its exit transition must not look
            // like a newly opened dialog later, so compare what stays open.
            let open_dialogs = self
                .active_dialogs
                .iter()
                .filter(|dialog| !dialog.closing)
                .count();

            // Save for new dialogs opened during animation to maintain focus chain
            self.pending_focus_restore = Some(handle.downgrade());

            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(*ANIMATION_DURATION).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let current_open_dialogs = this
                        .active_dialogs
                        .iter()
                        .filter(|dialog| !dialog.closing)
                        .count();
                    // Only restore focus if no new dialogs were opened
                    // during the animation, and nothing else has taken the
                    // focus since the dialog blurred the window on close.
                    if current_open_dialogs == open_dialogs && window.focused(cx).is_none() {
                        // Confirming can remove the control that opened the
                        // dialog; focus the overlay below it instead.
                        let target = Some(&handle)
                            .filter(|handle| handle.is_rendered(window))
                            .or_else(|| this.modal_focus_container())
                            .unwrap_or(&handle)
                            .clone();
                        window.focus(&target, cx);
                    }
                    this.pending_focus_restore = None;
                });
            })
            .detach();
        }
        gpui_base::TextSelection::clear(window, cx);
        cx.notify();
    }

    pub fn close_all_dialogs(&mut self, window: &mut Window, cx: &mut Context<'_, WindowState>) {
        self.focused_input = None;
        let previous_focused_handle = self
            .active_dialogs
            .first()
            .and_then(|d| d.previous_focused_handle.clone());

        // Dialogs with an exit transition leave by animating; the rest go now.
        self.active_dialogs
            .retain(|dialog| dialog.closing || dialog.exit_enabled.get());
        for dialog in &mut self.active_dialogs {
            Self::begin_dialog_exit(dialog, window, cx);
        }

        if let Some(handle) = previous_focused_handle.and_then(|h| h.upgrade()) {
            window.focus(&handle, cx);
        }
        gpui_base::TextSelection::clear(window, cx);
        cx.notify();
    }

    pub fn open_sheet_at<F>(
        &mut self,
        placement: Placement,
        build: F,
        window: &mut Window,
        cx: &mut Context<'_, WindowState>,
    ) where
        F: Fn(Sheet, &mut Window, &mut App) -> Sheet + 'static,
    {
        let previous_focused_handle = self
            .active_sheet
            .take()
            .and_then(|s| s.previous_focused_handle)
            .or_else(|| window.focused(cx).map(|h| h.downgrade()));

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let selection_scope = self.allocate_text_selection_scope();
        self.active_sheet = Some(ActiveSheet {
            focus_handle,
            previous_focused_handle,
            placement,
            selection_scope,
            builder: Rc::new(build),
        });
        // Opening a modal confines selection to it; drop any background
        // selection so it cannot linger (or be copied) under the modal.
        gpui_base::TextSelection::clear(window, cx);
        cx.notify();
    }

    pub fn close_sheet(&mut self, window: &mut Window, cx: &mut Context<'_, WindowState>) {
        self.focused_input = None;
        // The trigger may have left the tree while the sheet was open. Focusing
        // it anyway would leave a handle that is no longer rendered, and every
        // key event dispatched from it is dropped; fall back to the overlay
        // that is still open, if any, or to nothing.
        let sheet = self.active_sheet.take();
        let previous_handle = sheet
            .as_ref()
            .and_then(|s| s.previous_focused_handle.as_ref())
            .and_then(|h| h.upgrade())
            .filter(|h| h.is_rendered(window));
        // A sheet opened from a dialog returns the focus into that dialog, which
        // is no place to return it to once the dialog closes as well.
        let opened_from_dialog = previous_handle.as_ref().is_some_and(|handle| {
            self.active_dialogs
                .iter()
                .any(|dialog| dialog.focus_handle.contains(handle, window))
        });
        if let Some(sheet) = sheet
            && let Some(dialog) = self.active_dialogs.iter_mut().find(|d| !d.closing)
        {
            // A dialog stays open above the sheet and keeps the focus. One that
            // was opened from the sheet returns it to where the sheet would.
            let opener = dialog.previous_focused_handle.as_ref();
            if !opened_from_dialog
                && opener
                    .and_then(|h| h.upgrade())
                    .is_none_or(|opener| sheet.focus_handle.contains(&opener, window))
            {
                dialog.previous_focused_handle = sheet.previous_focused_handle;
            }
            if let Some(container) = self.modal_focus_container().cloned()
                && !container.contains_focused(window, cx)
            {
                let target = previous_handle.filter(|h| container.contains(h, window));
                window.focus(target.as_ref().unwrap_or(&container), cx);
            }
        } else if let Some(previous_handle) = previous_handle {
            window.focus(&previous_handle, cx);
        } else if let Some(container) = self.modal_focus_container().cloned() {
            window.focus(&container, cx);
        } else {
            window.blur(cx);
        }
        gpui_base::TextSelection::clear(window, cx);
        cx.notify();
    }

    pub fn push_notification(
        &mut self,
        note: impl Into<Notification>,
        window: &mut Window,
        cx: &mut Context<'_, WindowState>,
    ) {
        self.notification
            .update(cx, |view, cx| view.push(note, window, cx));
        cx.notify();
    }

    /// Removes all notifications whose id matches `T`, including ones registered with
    /// either [`Notification::id`] or [`Notification::id1`] (any key).
    pub fn remove_notification<T: Sized + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, WindowState>,
    ) {
        self.notification.update(cx, |view, cx| {
            view.close_by_type(TypeId::of::<T>(), window, cx);
        });
        cx.notify();
    }

    /// Removes the notification matching the given type and element id (paired with [`Notification::id1`]).
    pub fn remove_notification1<T: Sized + 'static>(
        &mut self,
        key: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut Context<'_, WindowState>,
    ) {
        let key = key.into();
        self.notification.update(cx, |view, cx| {
            view.close((TypeId::of::<T>(), key), window, cx);
        });
        cx.notify();
    }

    pub fn clear_notifications(&mut self, window: &mut Window, cx: &mut Context<'_, WindowState>) {
        self.notification
            .update(cx, |view, cx| view.clear(window, cx));
        cx.notify();
    }

    /// Get the tooltip overlay entity for this window.
    pub(crate) fn tooltip_overlay(
        window: &Window,
        cx: &App,
    ) -> Option<Entity<gpui_base::TooltipOverlay>> {
        let root = Self::entity(window, cx)?;
        Some(root.read(cx).tooltip_overlay.clone())
    }

    /// Only the current trigger may request a hide. Hover listeners run in
    /// reverse paint order, so a new trigger can enter before the old one leaves.
    pub(crate) fn tooltip_overlay_for_trigger(
        trigger: &GlobalElementId,
        bounds: Bounds<Pixels>,
        lifetime: &std::rc::Weak<TooltipTriggerLifetime>,
        hovered: bool,
        window: &Window,
        cx: &mut App,
    ) -> Option<Entity<gpui_base::TooltipOverlay>> {
        Self::entity(window, cx)?.update(cx, |state, cx| {
            if hovered {
                state.tooltip_hovered_trigger = Some(trigger.clone());
                state.tooltip_hovered_bounds = Some(bounds);
                state.tooltip_trigger_released = Some(Self::hide_tooltip_on_release(lifetime, cx));
            } else if state.tooltip_hovered_trigger.as_ref() == Some(trigger) {
                state.tooltip_hovered_trigger = None;
                state.tooltip_hovered_bounds = None;
                state.tooltip_trigger_released = None;
            } else {
                return None;
            }
            Some(state.tooltip_overlay.clone())
        })
    }

    /// Hides the tooltip once its hovered trigger has left the tree.
    ///
    /// The trigger's element state owns the entity observed here, and GPUI
    /// drops that state after the first frame without the trigger. A reused
    /// cached subtree keeps it. This cannot be checked while Root renders:
    /// GPUI Fast can draw a changed view without rendering Root around it.
    fn hide_tooltip_on_release(
        lifetime: &std::rc::Weak<TooltipTriggerLifetime>,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let guard = cx.new(|_| ());
        let released = cx.observe_release(&guard, |state, _, cx| {
            state.tooltip_hovered_trigger = None;
            state.tooltip_hovered_bounds = None;
            state.tooltip_trigger_released = None;
            state
                .tooltip_overlay
                .update(cx, |overlay, cx| overlay.hide(cx));
        });
        // If the trigger is already gone, the guard drops here and the
        // tooltip hides at the next flush.
        if let Some(lifetime) = lifetime.upgrade() {
            lifetime.replace(Some(guard));
        }
        released
    }

    /// Keeps the tooltip of the trigger at `bounds` dismissed until the
    /// pointer moves outside them.
    ///
    /// Nothing is drawn from the pressed trigger, so this does not notify:
    /// a notify would render every view that reads the window state again
    /// on every press of a button with a tooltip.
    pub(crate) fn press_tooltip_trigger(bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        Self::try_update(window, cx, |state, _, _| {
            state.tooltip_pressed_trigger = Some(bounds);
        });
    }

    pub(crate) fn is_tooltip_trigger_pressed(
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> bool {
        Self::try_read(window, cx)
            .is_some_and(|state| state.tooltip_pressed_trigger == Some(bounds))
    }

    /// Ends the press on the first pointer move outside the trigger, and
    /// dismisses the tooltip on any press.
    ///
    /// It is window-level because a removed or moved trigger never reports a
    /// hover-leave, and because a press that lands anywhere else must clear
    /// the tooltip its trigger left in the grace period: GPUI's native
    /// tooltip clears on any mouse down too.
    ///
    /// The listener is always mounted and reads the pressed trigger on each
    /// move, so neither a press nor its end has to render the window state
    /// again to add or remove it.
    fn tooltip_press_listener(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let state = cx.entity().downgrade();
        let press_state = state.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    let pressed_elsewhere = state
                        .read(cx)
                        .tooltip_pressed_trigger
                        .is_some_and(|bounds| !bounds.contains(&event.position));
                    if pressed_elsewhere {
                        state.update(cx, |state, _| state.tooltip_pressed_trigger = None);
                    }
                });
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let Some(state) = press_state.upgrade() else {
                        return;
                    };
                    let overlay = state.read(cx).tooltip_overlay.clone();
                    overlay.update(cx, |overlay, cx| overlay.hide(cx));
                });
            },
        )
    }

    /// Get the fallback native-menu overlay entity for this window.
    pub(crate) fn native_menu_overlay(
        window: &Window,
        cx: &App,
    ) -> Option<Entity<FallbackMenuOverlay>> {
        let root = Self::entity(window, cx)?;
        Some(root.read(cx).native_menu_overlay.clone())
    }
}

impl gpui_base::RootPlugin for WindowStateHost {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_rem_size(cx.theme().font_size);
        let scope = self.state.read(cx).active_text_selection_scope();
        TextSelection::activate_scope(scope, window, cx);
    }

    fn style(&self, surface: &mut gpui::Stateful<gpui::Div>, window: &mut Window, cx: &mut App) {
        use gpui::Refineable as _;
        // The surface's background must follow the window's rounded corners.
        let radii = window_border::window_corner_radii(window, cx);
        surface.style().refine(
            &gpui::StyleRefinement::default()
                .font_family(cx.theme().font_family.clone())
                .bg(cx.theme().tokens.background)
                .text_color(cx.theme().foreground)
                .rounded_tl(radii.top_left)
                .rounded_tr(radii.top_right)
                .rounded_bl(radii.bottom_left)
                .rounded_br(radii.bottom_right),
        );
        // Text starts on the right in a right-to-left interface; elements
        // that set their own alignment keep it.
        if gpui_base::LayoutDirection::global(cx).is_rtl() {
            surface.style().text.text_align = Some(gpui::TextAlign::Right);
        }
    }

    fn decorate(
        &self,
        surface: gpui::AnyElement,
        _root: &gpui_base::Root,
        _window: &mut Window,
        _cx: &mut App,
    ) -> impl IntoElement {
        window_border().child(surface)
    }

    fn has_open_layers(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        state.active_sheet.is_some()
            || !state.active_dialogs.is_empty()
            || !state.notification.read(cx).notifications().is_empty()
    }
}

impl Render for WindowState {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .child(WindowStateLayers { root: cx.entity() })
            .child(self.touch_selection_overlay.clone())
            .child(self.tooltip_overlay.clone())
            .child(self.tooltip_press_listener(cx))
            .child(self.native_menu_overlay.clone())
    }
}

const ROOT_MISSING: &str =
    "component window state is missing; call gpui_component::init before gpui_kit::open_window";

/// Window-level layers, always mounted once after the application content.
/// Child view caching does not affect their ownership or rendering.
#[derive(IntoElement)]
struct WindowStateLayers {
    root: Entity<WindowState>,
}

impl RenderOnce for WindowStateLayers {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let root = self.root;
        div()
            .absolute()
            .inset_0()
            .debug_selector(|| "root-layers".to_string())
            .children(WindowState::sheet_layer(root.clone(), window, cx))
            .children(WindowState::dialog_layer(&root, window, cx))
            .children(WindowState::notification_layer(&root, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::WindowState;
    use crate::WindowExt as _;
    use gpui::{
        AppContext as _, Bounds, Context, FocusHandle, InteractiveElement as _, IntoElement,
        ParentElement as _, Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window,
        canvas, div, px, size,
    };
    use std::{cell::Cell, rc::Rc, time::Duration};

    struct BottomBarDemo {
        bar: Rc<Cell<Option<Bounds<Pixels>>>>,
    }

    impl Render for BottomBarDemo {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let bar = self.bar.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_1().w_full())
                .child(div().h(px(40.)).w_full().child(
                    canvas(move |bounds, _, _| bar.set(Some(bounds)), |_, _, _, _| {}).size_full(),
                ))
        }
    }

    /// #3857: with every component layer installed (window border, overlay
    /// layers), a `size_full` view still fills the window height.
    #[gpui::test]
    fn size_full_view_fills_window_height(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let bar = Rc::new(Cell::new(None));
        let (_, cx) = cx.add_window_view({
            let bar = bar.clone();
            move |window, cx| {
                let view = cx.new(|_| BottomBarDemo { bar });
                crate::Root::new(view, window, cx)
            }
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        let viewport = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.viewport_size()
        });
        let bounds = bar.get().expect("bar painted");
        assert_eq!(
            bounds.bottom(),
            viewport.height,
            "bar {bounds:?}, viewport {viewport:?}"
        );
    }

    struct FocusHost {
        base: FocusHandle,
    }

    impl Render for FocusHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(div().track_focus(&self.base))
        }
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    #[derive(Clone, Default)]
    struct PaintOrder(Rc<std::cell::RefCell<Vec<&'static str>>>);

    impl PaintOrder {
        fn mark(&self, name: &'static str) -> impl IntoElement + use<> {
            let order = self.clone();
            canvas(
                |_, _, _| (),
                move |_, _, _, _| order.0.borrow_mut().push(name),
            )
            .size(px(16.))
        }

        fn notify(&self, cx: &mut VisualTestContext) {
            let order = self.clone();
            cx.update(|window, cx| {
                window.push_notification(
                    crate::notification::Notification::new()
                        .autohide(false)
                        .content(move |_, _, _| order.mark("notification").into_any_element()),
                    cx,
                );
            });
        }

        fn draw(&self, cx: &mut VisualTestContext) -> Vec<&'static str> {
            cx.update(|window, cx| {
                self.0.borrow_mut().clear();
                window.refresh();
                window.draw(cx).clear(cx);
                self.0.take()
            })
        }
    }

    fn after_closed_dialogs(cx: &mut TestAppContext, count: usize) -> &mut VisualTestContext {
        cx.update(crate::init);
        cx.update(|cx| cx.set_reduce_motion(true));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| FocusHost {
                base: cx.focus_handle(),
            });
            crate::Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            for _ in 0..count {
                window.open_dialog(cx, |dialog, _, _| dialog);
                window.close_dialog(cx);
            }
        });
        cx
    }

    #[gpui::test]
    fn notifications_paint_above_the_fifth_dialog(cx: &mut TestAppContext) {
        let cx = after_closed_dialogs(cx, 4);
        let order = PaintOrder::default();
        cx.update(|window, cx| {
            let dialog_order = order.clone();
            window.open_alert_dialog(cx, move |dialog, _, _| {
                dialog.child(dialog_order.mark("dialog"))
            });
        });
        order.notify(cx);
        settle(cx);
        assert_eq!(order.draw(cx), ["dialog", "notification"]);
    }

    fn open_select_dialog(cx: &mut VisualTestContext, order: &PaintOrder) {
        use crate::select::{SearchableVec, Select, SelectState};

        let state = cx.update(|window, cx| {
            let state = cx.new(|cx| {
                SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
            });
            let select = state.clone();
            let order = order.clone();
            window.open_dialog(cx, move |dialog, _, _| {
                let popup = order.clone();
                dialog
                    .child(order.mark("dialog"))
                    .child(Select::new(&select).empty(move |_, _| popup.mark("popup")))
            });
            state
        });
        settle(cx);
        cx.update(|window, cx| state.update(cx, |state, cx| state.focus(window, cx)));
        cx.simulate_keystrokes("down");
        settle(cx);
    }

    #[gpui::test]
    fn a_select_popup_paints_above_its_dialog_after_many_opens(cx: &mut TestAppContext) {
        let cx = after_closed_dialogs(cx, 201);
        let order = PaintOrder::default();
        open_select_dialog(cx, &order);
        assert_eq!(order.draw(cx), ["dialog", "popup"]);
    }

    #[gpui::test]
    fn a_deep_stack_preserves_paint_order_below_popups_and_notifications(cx: &mut TestAppContext) {
        let cx = after_closed_dialogs(cx, 0);
        let order = PaintOrder::default();
        cx.update(|window, cx| {
            for _ in 0..gpui_base::POPUP_PRIORITY {
                window.open_dialog(cx, |dialog, _, _| dialog);
            }
            let lower = order.clone();
            window.open_dialog(cx, move |dialog, _, _| dialog.child(lower.mark("lower")));
        });
        open_select_dialog(cx, &order);
        order.notify(cx);
        settle(cx);
        assert_eq!(order.draw(cx), ["lower", "dialog", "popup", "notification"]);
    }

    #[derive(IntoElement)]
    struct DialogField(Rc<Cell<Option<gpui::EntityId>>>);

    impl gpui::RenderOnce for DialogField {
        fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
            let state = window.use_keyed_state("field", cx, |_, _| ());
            self.0.set(Some(state.entity_id()));
            div()
        }
    }

    fn dialog_window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| FocusHost {
                base: cx.focus_handle(),
            });
            crate::Root::new(view, window, cx)
        })
        .1
    }

    #[gpui::test]
    fn active_dialog_is_the_top_one_even_if_the_lower_one_has_focus(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = dialog_window(cx);
        cx.update(|window, cx| {
            assert_eq!(window.active_dialog(cx), None);
            let a = window.open_dialog(cx, |dialog, _, _| dialog);
            let focus_a = window.focused(cx).unwrap();
            assert_eq!(window.active_dialog(cx), Some(a));
            let b = window.open_dialog(cx, |dialog, _, _| dialog);
            assert_eq!(window.active_dialog(cx), Some(b));

            focus_a.focus(window, cx);
            assert_eq!(window.active_dialog(cx), Some(b));
            assert!(focus_a.is_focused(window));

            window.close_dialog(cx);
            assert_eq!(window.active_dialog(cx), Some(a));
            window.close_dialog(cx);
            assert_eq!(window.active_dialog(cx), None);
        });
    }

    #[gpui::test]
    fn dialog_ids_are_not_reused_or_shared_between_windows(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let foreign =
            dialog_window(cx).update(|window, cx| window.open_dialog(cx, |dialog, _, _| dialog));
        let cx = dialog_window(cx);
        cx.update(|window, cx| {
            let trigger = cx.focus_handle();
            trigger.focus(window, cx);
            let id = window.open_dialog(cx, |dialog, _, _| dialog);
            assert_ne!(id, foreign);
            window.close_dialog_by_id(foreign, cx);
            assert_eq!(window.active_dialog(cx), Some(id));

            window.blur(cx);
            window.close_dialog(cx);
            assert!(trigger.is_focused(window));

            let next = window.open_dialog(cx, |dialog, _, _| dialog);
            assert_ne!(next, id);
            window.close_dialog_by_id(id, cx);
            assert_eq!(window.active_dialog(cx), Some(next));
        });
    }

    #[gpui::test]
    fn active_dialog_skips_exiting_dialogs(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| cx.set_reduce_motion(false));
        let cx = dialog_window(cx);
        let (a, b) = cx.update(|window, cx| {
            let a = window.open_dialog(cx, |dialog, _, _| dialog);
            let b = window.open_dialog(cx, |dialog, _, _| dialog);
            (a, b)
        });
        settle(cx);
        cx.update(|window, cx| {
            assert_eq!(window.active_dialog(cx), Some(b));
            window.close_dialog(cx);
            assert!(WindowState::read(window, cx).active_dialogs[1].closing);
            assert_eq!(window.active_dialog(cx), Some(a));
            window.close_dialog(cx);
            assert_eq!(window.active_dialog(cx), None);
            assert!(!window.has_active_dialog(cx));
        });
    }

    /// Two dialogs over a base element. Closing the buried one keeps focus on the top
    /// one; closing the top one then returns focus to the base element, not to the
    /// buried dialog's trigger (its `previous_focused_handle` was handed up).
    #[gpui::test]
    fn closing_a_buried_dialog_keeps_focus_above_it(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            crate::Theme::update(cx, |theme| theme.motion.duration_normal = Duration::ZERO)
        });
        let (base, a, b) =
            cx.update(|cx| (cx.focus_handle(), cx.focus_handle(), cx.focus_handle()));
        let (_, cx) = cx.add_window_view({
            let base = base.clone();
            move |window, cx| {
                let view = cx.new(|_| FocusHost { base });
                crate::Root::new(view, window, cx)
            }
        });
        cx.update(|window, cx| base.focus(window, cx));
        settle(cx);

        let mut ids = Vec::new();
        let upper = Rc::new(Cell::new(None));
        for (inner, field) in [(a, Rc::default()), (b.clone(), upper.clone())] {
            let content = inner.clone();
            ids.push(cx.update(|window, cx| {
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog.child(
                        div()
                            .track_focus(&content)
                            .child(DialogField(field.clone())),
                    )
                })
            }));
            settle(cx);
            cx.update(|window, cx| inner.focus(window, cx));
            settle(cx);
        }
        let (id_a, id_b) = (ids[0], ids[1]);
        cx.update(|window, cx| {
            assert_eq!(WindowState::read(window, cx).active_dialogs.len(), 2);
            assert!(b.is_focused(window));
        });

        // Buried dialog A closes; the top one keeps focus.
        let field = upper.take().expect("upper dialog rendered");
        cx.update(|window, cx| window.close_dialog_by_id(id_a, cx));
        settle(cx);
        assert_eq!(upper.get(), Some(field));
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            assert_eq!(state.active_dialogs.len(), 1);
            assert!(state.active_dialogs[0].focus_handle().contains(&b, window));
            assert!(b.is_focused(window));
        });

        // Closing A again is a no-op.
        cx.update(|window, cx| window.close_dialog_by_id(id_a, cx));
        settle(cx);
        cx.update(|window, cx| {
            assert_eq!(WindowState::read(window, cx).active_dialogs.len(), 1);
            assert!(b.is_focused(window));
        });

        // Top dialog closes; focus returns to the base element the chain now points at.
        cx.update(|window, cx| window.close_dialog_by_id(id_b, cx));
        settle(cx);
        cx.update(|window, cx| {
            assert!(WindowState::read(window, cx).active_dialogs.is_empty());
            assert!(base.is_focused(window));
        });
    }

    /// A window whose root is replaced by another root keeps a window state:
    /// the old root is released after the new one is built, and must not
    /// take the new root's state with it.
    #[gpui::test]
    fn a_replaced_root_keeps_its_window_state(cx: &mut TestAppContext) {
        use gpui::VisualContext as _;

        cx.update(crate::init);
        let (first, second) = cx.update(|cx| (cx.focus_handle(), cx.focus_handle()));
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| FocusHost { base: first });
            crate::Root::new(view, window, cx)
        });
        settle(cx);

        cx.replace_root_view(move |window, cx| {
            let view = cx.new(|_| FocusHost { base: second });
            crate::Root::new(view, window, cx)
        });
        settle(cx);

        cx.update(|window, cx| {
            window.open_dialog(cx, |dialog, _, _| dialog.child("Dialog"));
        });
        settle(cx);
        cx.update(|window, cx| {
            assert_eq!(WindowState::read(window, cx).active_dialogs.len(), 1);
        });
    }

    /// With the default exit transition, a buried dialog is marked closing and then
    /// unmounted once the transition ends, while focus stays in the top dialog.
    #[gpui::test]
    fn a_buried_dialog_plays_its_exit_transition(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| cx.set_reduce_motion(false));
        let (base, a, b) =
            cx.update(|cx| (cx.focus_handle(), cx.focus_handle(), cx.focus_handle()));
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| FocusHost { base });
            crate::Root::new(view, window, cx)
        });
        let mut ids = Vec::new();
        for inner in [a, b.clone()] {
            let content = inner.clone();
            ids.push(cx.update(|window, cx| {
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog.child(div().track_focus(&content))
                })
            }));
            cx.executor().advance_clock(Duration::from_secs(1));
            settle(cx);
            cx.update(|window, cx| inner.focus(window, cx));
            settle(cx);
        }

        cx.update(|window, cx| window.close_dialog_by_id(ids[0], cx));
        settle(cx);
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            assert_eq!(state.active_dialogs.len(), 2);
            assert!(state.active_dialogs[0].closing);
            assert!(!state.active_dialogs[1].closing);
            assert!(b.is_focused(window));
        });

        cx.executor().advance_clock(Duration::from_secs(1));
        settle(cx);
        settle(cx);
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            assert_eq!(state.active_dialogs.len(), 1);
            assert!(state.active_dialogs[0].focus_handle().contains(&b, window));
            assert!(b.is_focused(window));
        });
    }

    struct PickTarget;

    impl Render for PickTarget {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use gpui::InteractiveElement as _;
            div().id("pick-target").size_full()
        }
    }

    /// #3056: with no dialog, sheet or toast open, the Inspector picks the
    /// application content instead of the empty full-window overlay layers.
    #[gpui::test]
    fn inspector_picks_content_below_idle_layers(cx: &mut TestAppContext) {
        let picked = Rc::new(std::cell::RefCell::new(None));
        cx.update(|cx| {
            crate::init(cx);
            let picked = picked.clone();
            cx.set_inspector_renderer(Box::new(move |inspector, _, _| {
                *picked.borrow_mut() = inspector
                    .active_element_id()
                    .map(|id| format!("{:?}", id.path.global_id));
                div().into_any_element()
            }));
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| PickTarget);
            crate::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.update(|window, cx| {
            window.toggle_inspector(cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_mouse_move(
            gpui::point(px(100.), px(300.)),
            None,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_move(
            gpui::point(px(100.), px(310.)),
            None,
            gpui::Modifiers::none(),
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let picked = picked.borrow().clone().expect("an element is picked");
        assert!(picked.contains("pick-target"), "picked {picked}");
    }

    /// Views under Root that read the window state while they render.
    #[cfg(feature = "gpui-fast")]
    mod retained {
        use std::{cell::Cell, rc::Rc};

        use gpui::{
            AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
            TestAppContext, Window, div,
        };

        use crate::WindowExt as _;

        struct Ticker(usize);

        impl Render for Ticker {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(self.0.to_string())
            }
        }

        /// A page that asks whether a dialog is open, counting its renders.
        struct Page {
            ticker: Entity<Ticker>,
            renders: Rc<Cell<usize>>,
        }

        impl Render for Page {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let dialog_open = window.has_active_dialog(cx);
                div()
                    .child(format!("{dialog_open}"))
                    .child(self.ticker.clone())
            }
        }

        /// Root renders again whenever a view under it notifies, and runs its
        /// plugins as it does. A page that read the window state is not built
        /// again for a change in a view it only contains.
        #[gpui::test]
        fn a_root_render_leaves_views_that_read_the_window_state_retained(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let renders = Rc::new(Cell::new(0));
            let ticker = cx.new(|_| Ticker(0));
            let (_, cx) = cx.add_window_view({
                let renders = renders.clone();
                let ticker = ticker.clone();
                move |window, cx| {
                    let page = cx.new(|_| Page { ticker, renders });
                    crate::Root::new(page, window, cx)
                }
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let rendered = renders.get();
            for tick in 1..=3 {
                cx.update(|window, cx| {
                    ticker.update(cx, |ticker, cx| {
                        ticker.0 = tick;
                        cx.notify();
                    });
                    window.draw(cx).clear(cx);
                });
            }
            assert_eq!(renders.get(), rendered, "the page was built again");
        }
    }
}
