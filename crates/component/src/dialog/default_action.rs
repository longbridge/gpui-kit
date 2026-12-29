use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Div, Element, ElementId, FocusHandle, GlobalElementId,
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

/// The part of a dialog that is being laid out.
#[derive(Clone)]
struct Scope {
    action: DefaultAction,
    in_footer: bool,
}

thread_local! {
    /// Not a GPUI global: GPUI Fast renders a view that read a global again
    /// whenever it changes, and this one changes on every layout.
    static CURRENT: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

impl DefaultAction {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            footer_start: cx.focus_handle(),
            button: Rc::default(),
        }
    }

    /// Makes `button` the default action of the dialog footer it renders in.
    /// Does nothing outside a dialog footer. The last of several buttons wins.
    pub(crate) fn offer(button: &FocusHandle) {
        CURRENT.with_borrow(|scope| {
            if let Some(scope) = scope.as_ref().filter(|scope| scope.in_footer) {
                *scope.action.button.borrow_mut() = Some(button.clone());
            }
        });
    }

    /// The dialog whose content is being laid out, for a footer placed there.
    /// `None` inside a footer, which already belongs to its dialog.
    pub(crate) fn of_content() -> Option<Self> {
        CURRENT.with_borrow(|scope| {
            scope
                .as_ref()
                .filter(|scope| !scope.in_footer)
                .map(|scope| scope.action.clone())
        })
    }

    /// Wraps the content of the dialog, where a footer can be placed too.
    pub(crate) fn content(&self, content: impl IntoElement) -> ScopeElement {
        self.scope(false, content.into_any_element())
    }

    /// Places the footer of the dialog in its `container`.
    pub(crate) fn footer(
        &self,
        container: Div,
        children: impl IntoIterator<Item = AnyElement>,
    ) -> ScopeElement {
        let button = self.button.clone();
        let footer = container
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
            .children(children);
        self.scope(true, footer.into_any_element())
    }

    fn scope(&self, in_footer: bool, child: AnyElement) -> ScopeElement {
        ScopeElement {
            scope: Scope {
                action: self.clone(),
                in_footer,
            },
            child,
        }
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

/// Lays its child out with `scope` as the [`CURRENT`] one.
pub(crate) struct ScopeElement {
    scope: Scope,
    child: AnyElement,
}

impl Element for ScopeElement {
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
        let outer = CURRENT.replace(Some(self.scope.clone()));
        let layout_id = self.child.request_layout(window, cx);
        CURRENT.set(outer);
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
