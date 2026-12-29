use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Div, Element, ElementId, FocusHandle, Global, GlobalElementId,
    InspectorElementId, InteractiveElement as _, IntoElement, LayoutId, ParentElement as _, Pixels,
    Styled as _, Window, div,
};

/// The default action of an open dialog: the primary button in its footer,
/// which takes the initial focus so that Enter runs it.
///
/// The button is found while the footer lays out, because the footer is an
/// arbitrary element: a button inside it offers itself through
/// [`Self::offer`].
#[derive(Clone)]
pub(crate) struct DefaultAction {
    /// Sits right before the footer in the tab order.
    footer_start: FocusHandle,
    button: Rc<RefCell<Option<FocusHandle>>>,
}

/// The dialog whose footer is being laid out.
#[derive(Default)]
struct CurrentFooter(Option<DefaultAction>);

impl Global for CurrentFooter {}

impl DefaultAction {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            footer_start: cx.focus_handle(),
            button: Rc::default(),
        }
    }

    /// Makes `button` the default action of the dialog footer it renders in.
    /// Does nothing outside a dialog footer. The last of several buttons wins.
    pub(crate) fn offer(button: &FocusHandle, cx: &App) {
        if let Some(CurrentFooter(Some(action))) = cx.try_global::<CurrentFooter>() {
            *action.button.borrow_mut() = Some(button.clone());
        }
    }

    /// Places the footer of the dialog in its `container`.
    pub(crate) fn footer(&self, container: Div, footer: AnyElement) -> impl IntoElement + use<> {
        let button = self.button.clone();
        container
            .child(div().absolute().size_0().track_focus(&self.footer_start))
            // The key press that opened the dialog may still be held when it
            // appears. Its repeats must not arm the button, or releasing the
            // key would activate it.
            .capture_key_down(move |event, window, _| {
                if event.is_held
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && button
                        .borrow()
                        .as_ref()
                        .is_some_and(|button| button.is_focused(window))
                {
                    window.prevent_default();
                }
            })
            .child(FooterScope {
                action: self.clone(),
                child: footer,
            })
    }

    /// Moves focus from the first control of the dialog to the default action.
    /// A control before the footer keeps focus.
    pub(crate) fn focus_from_first_control(&self, window: &mut Window, cx: &mut App) {
        let Some(button) = self.button.borrow().clone() else {
            return;
        };
        let Some(first) = window.focused(cx) else {
            return;
        };
        self.footer_start.focus(window, cx);
        window.focus_next(cx);
        if first.is_focused(window) {
            button.focus(window, cx);
        } else {
            first.focus(window, cx);
        }
    }
}

/// Lays the footer out with its dialog as the [`CurrentFooter`].
struct FooterScope {
    action: DefaultAction,
    child: AnyElement,
}

impl Element for FooterScope {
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
        self.action.button.take();
        let current = CurrentFooter(Some(self.action.clone()));
        let outer = std::mem::replace(cx.default_global::<CurrentFooter>(), current);
        let layout_id = self.child.request_layout(window, cx);
        *cx.default_global::<CurrentFooter>() = outer;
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
        self.child.prepaint(window, cx);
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
        self.child.paint(window, cx);
    }
}
