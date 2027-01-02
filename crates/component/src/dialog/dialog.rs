use super::CONTENT_CONTEXT;
use super::entrance::{DialogEntrance, EntranceSurface};
use crate::root::WindowState;
use gpui_base::TestSupportExt as _;
use std::{cell::Cell, rc::Rc, sync::LazyLock, time::Duration};

use gpui::{
    Action, Anchor, AnyElement, App, BoxShadow, ClickEvent, Edges, FocusHandle, Hsla,
    InteractiveElement, IntoElement, ParentElement, Pixels, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, WindowControlArea, anchored, div, hsla, point,
    prelude::FluentBuilder, px,
};
use gpui_base::{ElementExt as _, LogicalStyledExt as _, TextSelectionScopeId, motion::Transition};
use rust_i18n::t;

use crate::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt, TITLE_BAR_HEIGHT, WindowExt as _,
    animation::cubic_bezier,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DefaultAction, DialogContent, DialogDispatchAnchor, DialogId, DialogTitle},
    scroll::ScrollableElement as _,
    styled::FOCUS_RING_WIDTH,
    v_flex,
};

pub static ANIMATION_DURATION: LazyLock<Duration> = LazyLock::new(|| Duration::from_secs_f64(0.25));
pub use gpui_base::actions::{Cancel, Confirm};

type OkHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static>;
type CancelHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static>;
type CloseHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Overwrite `slot` only when `value` was explicitly set.
fn merge_field<T>(slot: &mut Option<T>, value: Option<T>) {
    if value.is_some() {
        *slot = value;
    }
}

/// Dialog button props.
///
/// Every field is unset until a builder sets it, and an unset field falls back
/// to its documented default when the dialog renders. Handing a value to
/// [`Dialog::button_props`] or [`crate::dialog::AlertDialog::button_props`]
/// therefore overrides only the fields that value sets: whatever the dialog
/// already carries — the Cancel button `AlertDialog::confirm` asked for, a
/// callback an earlier `on_ok` installed — survives.
#[derive(Clone, Default)]
pub struct DialogButtonProps {
    pub(crate) ok_text: Option<SharedString>,
    pub(crate) ok_variant: Option<ButtonVariant>,
    pub(crate) cancel_text: Option<SharedString>,
    pub(crate) cancel_variant: Option<ButtonVariant>,
    pub(crate) show_cancel: Option<bool>,
    pub(crate) on_ok: Option<OkHandler>,
    pub(crate) on_cancel: Option<CancelHandler>,
    pub(crate) on_close: Option<CloseHandler>,
}

impl DialogButtonProps {
    /// Sets the text of the OK button. Default is `OK`.
    pub fn ok_text(mut self, ok_text: impl Into<SharedString>) -> Self {
        self.ok_text = Some(ok_text.into());
        self
    }

    /// Sets the variant of the OK button. Default is `ButtonVariant::Primary`.
    pub fn ok_variant(mut self, ok_variant: ButtonVariant) -> Self {
        self.ok_variant = Some(ok_variant);
        self
    }

    /// Sets the text of the Cancel button. Default is `Cancel`.
    pub fn cancel_text(mut self, cancel_text: impl Into<SharedString>) -> Self {
        self.cancel_text = Some(cancel_text.into());
        self
    }

    /// Sets the variant of the Cancel button. Default is `ButtonVariant::default()`.
    pub fn cancel_variant(mut self, cancel_variant: ButtonVariant) -> Self {
        self.cancel_variant = Some(cancel_variant);
        self
    }

    /// Sets whether to show the Cancel button. Default is `false`.
    pub fn show_cancel(mut self, show_cancel: bool) -> Self {
        self.show_cancel = Some(show_cancel);
        self
    }

    /// Sets the callback for when the dialog is has been confirmed.
    ///
    /// The callback should return `true` to close the dialog, if return `false` the dialog will not be closed.
    pub fn on_ok(
        mut self,
        on_ok: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.on_ok = Some(Rc::new(on_ok));
        self
    }

    /// Sets the callback for when the dialog is has been canceled.
    ///
    /// The callback should return `true` to close the dialog, if return `false` the dialog will not be closed.
    pub fn on_cancel(
        mut self,
        on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.on_cancel = Some(Rc::new(on_cancel));
        self
    }

    /// Takes over every field `other` sets and keeps the rest.
    pub(crate) fn merge(&mut self, other: Self) {
        merge_field(&mut self.ok_text, other.ok_text);
        merge_field(&mut self.ok_variant, other.ok_variant);
        merge_field(&mut self.cancel_text, other.cancel_text);
        merge_field(&mut self.cancel_variant, other.cancel_variant);
        merge_field(&mut self.show_cancel, other.show_cancel);
        merge_field(&mut self.on_ok, other.on_ok);
        merge_field(&mut self.on_cancel, other.on_cancel);
        merge_field(&mut self.on_close, other.on_close);
    }

    /// Whether the default footer renders a Cancel button. Default is `false`.
    pub(crate) fn is_cancel_shown(&self) -> bool {
        self.show_cancel.unwrap_or(false)
    }

    /// The confirm callback, defaulting to one that closes the dialog.
    pub(crate) fn ok_handler(&self) -> OkHandler {
        self.on_ok
            .clone()
            .unwrap_or_else(|| Rc::new(|_, _, _| true))
    }

    /// The cancel callback, defaulting to one that closes the dialog.
    pub(crate) fn cancel_handler(&self) -> CancelHandler {
        self.on_cancel
            .clone()
            .unwrap_or_else(|| Rc::new(|_, _, _| true))
    }

    /// The close callback, defaulting to one that does nothing.
    pub(crate) fn close_handler(&self) -> CloseHandler {
        self.on_close
            .clone()
            .unwrap_or_else(|| Rc::new(|_, _, _| {}))
    }

    pub(crate) fn render_ok(&self) -> AnyElement {
        let ok_text = self
            .ok_text
            .clone()
            .unwrap_or_else(|| t!("Dialog.ok").into());

        DialogButton {
            anchor_key: "dialog-ok-anchor",
            button: Button::new("ok")
                .label(ok_text)
                .with_variant(self.ok_variant.unwrap_or(ButtonVariant::Primary)),
            action: Rc::new(Confirm { secondary: false }),
        }
        .into_any_element()
    }

    pub(crate) fn render_cancel(&self) -> AnyElement {
        let cancel_text = self
            .cancel_text
            .clone()
            .unwrap_or_else(|| t!("Dialog.cancel").into());

        DialogButton {
            anchor_key: "dialog-cancel-anchor",
            button: Button::new("cancel")
                .label(cancel_text)
                .with_variant(self.cancel_variant.unwrap_or_default()),
            action: Rc::new(Cancel),
        }
        .into_any_element()
    }
}

/// A default dialog button: activating it dispatches `action` on the dialog
/// it sits in, whatever holds focus at that moment.
#[derive(IntoElement)]
struct DialogButton {
    /// Distinct per button: OK and Cancel render as siblings in one scope.
    anchor_key: &'static str,
    button: Button,
    action: Rc<dyn Action>,
}

impl RenderOnce for DialogButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let anchor = DialogDispatchAnchor::new(self.anchor_key, window, cx);
        self.button
            .child(anchor.element())
            // The key press that opened the dialog may still be held when it
            // appears. Its repeats must not arm the button, or releasing the
            // key would activate it.
            .capture_key_down(|event, window, _| {
                if event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    window.prevent_default();
                }
            })
            .on_click(move |_, window, cx| anchor.dispatch(&*self.action, window, cx))
    }
}

type ContentBuilderFn = Rc<dyn Fn(DialogContent, &mut Window, &mut App) -> DialogContent + 'static>;

#[derive(Clone)]
pub(crate) struct DialogProps {
    width: Pixels,
    max_width: Option<Pixels>,
    margin_top: Option<Pixels>,
    centered: bool,
    close_button: bool,

    overlay: bool,
    overlay_closable: bool,
    pub(crate) overlay_visible: bool,
    keyboard: bool,
    entrance: DialogEntrance,
}

impl Default for DialogProps {
    fn default() -> Self {
        Self {
            margin_top: None,
            centered: false,
            width: px(448.),
            max_width: None,
            overlay: true,
            keyboard: true,
            overlay_visible: false,
            close_button: true,
            overlay_closable: true,
            entrance: DialogEntrance::default(),
        }
    }
}

enum BaseDialogRoot {
    Dialog(gpui_base::Dialog),
    AlertDialog(gpui_base::AlertDialog),
}

macro_rules! map_base_root {
    ($self:expr, $method:ident($($arg:expr),* $(,)?)) => {
        match $self {
            BaseDialogRoot::Dialog(root) => BaseDialogRoot::Dialog(root.$method($($arg),*)),
            BaseDialogRoot::AlertDialog(root) => {
                BaseDialogRoot::AlertDialog(root.$method($($arg),*))
            }
        }
    };
}

impl BaseDialogRoot {
    fn stacked_layer(self, id: usize, index: usize, topmost: bool) -> Self {
        map_base_root!(self, stacked_layer(id, index, topmost))
    }
    fn focus_handle(self, focus: FocusHandle) -> Self {
        map_base_root!(self, focus_handle(focus))
    }
    fn close_on_escape(self, value: bool) -> Self {
        map_base_root!(self, close_on_escape(value))
    }
    fn close_on_backdrop_press(self, value: bool) -> Self {
        match self {
            Self::Dialog(root) => Self::Dialog(root.close_on_backdrop_press(value)),
            Self::AlertDialog(root) => Self::AlertDialog(root),
        }
    }
    fn dismiss_below_y(self, value: Pixels) -> Self {
        map_base_root!(self, dismiss_below_y(value))
    }
    fn accessibility_label(self, label: Option<SharedString>) -> Self {
        match label {
            Some(label) => map_base_root!(self, accessibility_label(label)),
            None => self,
        }
    }
    fn accessibility_description(self, description: Option<SharedString>) -> Self {
        match description {
            Some(description) => map_base_root!(self, accessibility_description(description)),
            None => self,
        }
    }
    fn backdrop(self, element: impl IntoElement) -> Self {
        map_base_root!(self, backdrop(element))
    }
    fn popup(self, element: impl IntoElement) -> Self {
        map_base_root!(self, popup(element))
    }
    fn on_ok(self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static) -> Self {
        map_base_root!(self, on_ok(handler))
    }
    fn on_cancel(
        self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        map_base_root!(self, on_cancel(handler))
    }
    fn on_close(self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        map_base_root!(self, on_close(handler))
    }
    fn request_close(self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        map_base_root!(self, request_close(handler))
    }
}

impl Styled for BaseDialogRoot {
    fn style(&mut self) -> &mut StyleRefinement {
        match self {
            Self::Dialog(root) => root.style(),
            Self::AlertDialog(root) => root.style(),
        }
    }
}

impl IntoElement for BaseDialogRoot {
    type Element = <gpui_base::Dialog as IntoElement>::Element;
    fn into_element(self) -> Self::Element {
        match self {
            Self::Dialog(root) => root.into_element(),
            Self::AlertDialog(root) => root.into_element(),
        }
    }
}

/// The shared entrance and exit sample for a mounted dialog.
///
/// Built by the window dialog layer with stable per-dialog identity.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DialogMotion {
    pub(crate) visibility: f32,
    pub(crate) closing: bool,
}

/// A modal to display content in a dialog box.
#[derive(IntoElement)]
pub struct Dialog {
    base: Option<BaseDialogRoot>,
    pub(crate) style: StyleRefinement,
    children: Vec<AnyElement>,
    trigger: Option<AnyElement>,
    title: Option<AnyElement>,
    /// The dialog's accessible name and description, taken from a plain-text
    /// title and description.
    pub(crate) accessible_title: Option<SharedString>,
    pub(crate) accessible_description: Option<SharedString>,
    pub(crate) header: Option<AnyElement>,
    pub(crate) footer: Option<AnyElement>,
    pub(crate) content_builder: Option<ContentBuilderFn>,
    pub(crate) props: DialogProps,

    pub(super) button_props: DialogButtonProps,

    /// Shared with the window dialog layer, which focuses it on opening.
    pub(crate) default_action: DefaultAction,
    /// Shared with the window dialog layer: set until the initial focus has
    /// settled.
    pub(crate) initial_focus_pending: Rc<Cell<bool>>,

    /// This will be change when open the dialog, the focus handle is create when open the dialog.
    pub(crate) focus_handle: FocusHandle,
    pub(crate) layer_ix: usize,
    /// The open dialogs beneath this one, which set its stacking offset.
    pub(crate) stack_depth: usize,
    pub(crate) selection_scope: TextSelectionScopeId,
    pub(crate) motion: Option<DialogMotion>,
    pub(crate) id: usize,
}

/// The text of a plain-text element, for the dialog's accessible name. A
/// composed element has no text to read before it renders, so it yields none.
pub(crate) fn plain_text(value: &dyn std::any::Any) -> Option<SharedString> {
    if let Some(text) = value.downcast_ref::<&'static str>() {
        Some(SharedString::new_static(text))
    } else if let Some(text) = value.downcast_ref::<String>() {
        Some(text.clone().into())
    } else {
        value.downcast_ref::<SharedString>().cloned()
    }
}

pub(crate) fn overlay_color(overlay: bool, cx: &App) -> Hsla {
    if !overlay {
        return hsla(0., 0., 0., 0.);
    }

    cx.theme().overlay
}

fn dialog_shadow(delta: f32) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: hsla(0., 0., 0., 0.1 * delta),
            offset: point(px(0.), px(20.)),
            blur_radius: px(25.),
            spread_radius: px(-5.),
            inset: false,
        },
        BoxShadow {
            color: hsla(0., 0., 0., 0.1 * delta),
            offset: point(px(0.), px(8.)),
            blur_radius: px(10.),
            spread_radius: px(-6.),
            inset: false,
        },
    ]
}

impl Dialog {
    /// Create a new dialog.
    pub fn new(cx: &mut App) -> Self {
        Self {
            base: Some(BaseDialogRoot::Dialog(gpui_base::Dialog::new(cx))),
            focus_handle: cx.focus_handle(),
            style: StyleRefinement::default(),
            trigger: None,
            title: None,
            accessible_title: None,
            accessible_description: None,
            header: None,
            footer: None,
            content_builder: None,
            props: DialogProps::default(),
            children: Vec::new(),
            layer_ix: 0,
            stack_depth: 0,
            selection_scope: TextSelectionScopeId::default(),
            button_props: DialogButtonProps::default(),
            default_action: DefaultAction::new(cx),
            initial_focus_pending: Rc::default(),
            motion: None,
            id: 0,
        }
    }

    /// Sets the trigger element for the dialog.
    ///
    /// When a trigger is set, the dialog will render as a trigger button that opens the dialog when clicked.
    pub fn trigger(mut self, trigger: impl IntoElement) -> Self {
        self.trigger = Some(trigger.into_any_element());
        self
    }

    /// Sets the content of the dialog.
    ///
    /// Unlike what [`ParentElement::child`] adds, it does not scroll in a window
    /// shorter than the dialog, as it may hold a header and a footer: give the
    /// part between them a scroll area, and the content `min_h_0()`.
    pub fn content<F>(mut self, builder: F) -> Self
    where
        F: Fn(DialogContent, &mut Window, &mut App) -> DialogContent + 'static,
    {
        self.content_builder = Some(Rc::new(builder));
        self
    }

    /// Sets the title of the dialog.
    ///
    /// A plain-text title (`&str`, `String` or `SharedString`) also names the
    /// dialog for assistive technology.
    pub fn title(mut self, title: impl IntoElement + 'static) -> Self {
        self.accessible_title = plain_text(&title);
        self.title = Some(title.into_any_element());
        self
    }

    /// Sets the header of the dialog, rendered above the title and content.
    pub(crate) fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    /// Sets the footer of the dialog, the footer will render at the bottom of the dialog, usually for action buttons.
    ///
    /// A plain `Dialog` never renders buttons from `button_props`: the props
    /// only install the callbacks behind the `Confirm` and `Cancel` actions.
    /// Compose the action buttons yourself — typically with a
    /// [`DialogFooter`](crate::dialog::DialogFooter) — or use an
    /// [`AlertDialog`](crate::dialog::AlertDialog), which builds a default
    /// footer from `button_props` when no footer is set.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    /// Set the button props of the dialog.
    ///
    /// This overrides only the fields `button_props` sets; the rest of the
    /// dialog's button configuration is kept, so the call order does not
    /// matter.
    ///
    /// On a plain `Dialog` these props install the callbacks behind the
    /// `Confirm` and `Cancel` actions and the labels an
    /// [`AlertDialog`](crate::dialog::AlertDialog) default footer would use;
    /// the dialog surface itself renders no buttons from them, see
    /// [`Self::footer`].
    pub fn button_props(mut self, button_props: DialogButtonProps) -> Self {
        self.button_props.merge(button_props);
        self
    }

    pub(crate) fn with_base_alert_dialog(mut self, base: gpui_base::AlertDialog) -> Self {
        self.base = Some(BaseDialogRoot::AlertDialog(base));
        self.props.overlay_closable = false;
        self
    }

    /// Sets the callback for when the dialog is closed.
    ///
    /// Called after [`Self::on_ok`] or [`Self::on_cancel`] callback.
    pub fn on_close(
        mut self,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.button_props.on_close = Some(Rc::new(on_close));
        self
    }

    /// Sets the callback for when the dialog is has been confirmed.
    ///
    /// The callback should return `true` to close the dialog, if return `false` the dialog will not be closed.
    pub fn on_ok(
        mut self,
        on_ok: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.button_props = self.button_props.on_ok(on_ok);
        self
    }

    /// Sets the callback for when the dialog is has been canceled.
    ///
    /// The callback should return `true` to close the dialog, if return `false` the dialog will not be closed.
    pub fn on_cancel(
        mut self,
        on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.button_props = self.button_props.on_cancel(on_cancel);
        self
    }

    /// Sets the false to hide close icon, default: true
    pub fn close_button(mut self, close_button: bool) -> Self {
        self.props.close_button = close_button;
        self
    }

    /// Set the top offset of the dialog, defaults to None, will use the 1/10 of the viewport height.
    pub fn margin_top(mut self, margin_top: impl Into<Pixels>) -> Self {
        self.props.margin_top = Some(margin_top.into());
        self
    }

    /// Centers the dialog vertically in the window, whatever its height, in
    /// place of the [`Self::margin_top`] offset.
    pub fn centered(mut self) -> Self {
        self.props.centered = true;
        self
    }

    /// Sets the width of the dialog, defaults to 448px.
    ///
    /// The dialog is never wider than the viewport minus a margin on each side.
    ///
    /// See also [`Self::width`]
    pub fn w(mut self, width: impl Into<Pixels>) -> Self {
        self.props.width = width.into();
        self
    }

    /// Sets the width of the dialog, defaults to 448px.
    ///
    /// The dialog is never wider than the viewport minus a margin on each side.
    pub fn width(mut self, width: impl Into<Pixels>) -> Self {
        self.props.width = width.into();
        self
    }

    /// Set the maximum width of the dialog, defaults to `None`.
    pub fn max_w(mut self, max_width: impl Into<Pixels>) -> Self {
        self.props.max_width = Some(max_width.into());
        self
    }

    /// Set the overlay of the dialog, defaults to `true`.
    pub fn overlay(mut self, overlay: bool) -> Self {
        self.props.overlay = overlay;
        self
    }

    /// Set the overlay closable of the dialog, defaults to `true`.
    ///
    /// When the overlay is clicked, the dialog will be closed.
    pub fn overlay_closable(mut self, overlay_closable: bool) -> Self {
        self.props.overlay_closable = overlay_closable;
        self
    }

    /// Set whether to support keyboard esc to close the dialog, defaults to `true`.
    pub fn keyboard(mut self, keyboard: bool) -> Self {
        self.props.keyboard = keyboard;
        self
    }

    /// Sets how the dialog enters, defaulting to [`DialogEntrance::SlideDown`].
    ///
    /// This controls the surface and backdrop together, and closing animates
    /// both back out. Reduced motion skips both and shows the final state
    /// immediately, as does [`DialogEntrance::None`].
    pub fn entrance(mut self, entrance: DialogEntrance) -> Self {
        self.props.entrance = entrance;
        self
    }

    /// How long the exit transition runs; `Duration::ZERO` closes in one frame.
    ///
    /// Mirrors the entrance: [`DialogEntrance::None`], reduced motion, and a
    /// zero theme duration leave nothing to animate out.
    pub(crate) fn exit_duration(&self, cx: &App) -> Duration {
        if cx.reduce_motion() {
            return Duration::ZERO;
        }

        match self.props.entrance {
            DialogEntrance::None => Duration::ZERO,
            DialogEntrance::SlideDown => *ANIMATION_DURATION,
            _ => cx.theme().motion_tokens().duration_normal,
        }
    }

    pub(crate) fn motion_transition(&self, cx: &App) -> Transition {
        let transition = Transition::new(self.exit_duration(cx));
        // Use the same curve in both directions: changing the curve at the
        // reversal would resample the entrance at a different position.
        if self.props.entrance == DialogEntrance::SlideDown {
            transition.ease(cubic_bezier(1. / 3., 0.72, 2. / 3., 1.))
        } else {
            let easing = cx.theme().motion_tokens().easing_enter.clone();
            transition.ease(move |delta| easing.sample(delta).clamp(0., 1.))
        }
    }

    pub(crate) fn has_overlay(&self) -> bool {
        self.props.overlay
    }

    pub(crate) fn with_props(mut self, props: DialogProps) -> Self {
        self.props = props;
        self
    }

    #[cfg(test)]
    fn defer_close_dialog(window: &mut Window, cx: &mut App) {
        WindowState::update(window, cx, |root, window, cx| {
            root.defer_close_dialog(window, cx);
        });
    }
}

impl ParentElement for Dialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Styled for Dialog {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl Dialog {
    fn render_trigger(self, trigger: AnyElement, _: &mut Window, _: &mut App) -> AnyElement {
        let content_builder = self.content_builder.clone();
        let style = self.style.clone();
        let props = self.props.clone();
        let button_props = self.button_props.clone();

        gpui_base::DialogTrigger::new(trigger)
            .on_open(move |window, cx| {
                let content_builder = content_builder.clone();
                let style = style.clone();
                let props = props.clone();
                let button_props = button_props.clone();
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog
                        .refine_style(&style)
                        .button_props(button_props.clone())
                        .with_props(props.clone())
                        .content({
                            let content_builder = content_builder.clone();
                            move |content, window, cx| {
                                if let Some(builder) = content_builder.clone() {
                                    builder(content, window, cx)
                                } else {
                                    content
                                }
                            }
                        })
                });
            })
            .into_any_element()
    }
}

impl RenderOnce for Dialog {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(trigger) = self.trigger.take() {
            return self.render_trigger(trigger, window, cx);
        }

        let layer_ix = self.layer_ix;
        let id = DialogId(window.window_handle().window_id(), self.id);
        let selection_scope = self.selection_scope;
        let on_close = self.button_props.close_handler();
        let on_ok = self.button_props.ok_handler();
        let initial_focus_pending = self.initial_focus_pending.clone();
        let on_cancel = self.button_props.cancel_handler();

        let window_paddings = crate::window_border::window_paddings(window);
        let view_size = window.viewport_size()
            - gpui::size(
                window_paddings.left + window_paddings.right,
                window_paddings.top + window_paddings.bottom,
            );
        // The dialog keeps this much of the viewport clear around its edges,
        // so a small window shrinks the surface instead of letting it run off
        // the window. A dialog that fits keeps `margin_top` (a tenth of the
        // viewport by default); an overflowing one is snapped up to this edge
        // margin so that the preferred offset does not waste usable height.
        let margin = cx.theme().spacing_tokens().lg;
        let layer_offset = px(self.stack_depth as f32 * 16.);
        let (anchor, y) = if self.props.centered {
            (Anchor::LeftCenter, view_size.height / 2.)
        } else {
            let y = self.props.margin_top.unwrap_or(view_size.height / 10.);
            (Anchor::TopLeft, y)
        };
        let y = y + layer_offset;
        let entrance = self.props.entrance;
        let motion = cx.theme().motion_tokens();
        let closing = self.motion.is_some_and(|motion| motion.closing);
        let visibility = self
            .motion
            .map_or(1.0, |motion| motion.visibility.clamp(0., 1.));
        // The backdrop paints in the base's deferred pass, where this
        // layer's opacity no longer applies, so the dim is painted here
        // instead: it then fades with the surface on the entrance too,
        // as it already did on the exit.
        let paint_overlay = self.props.overlay_visible;
        let travel = motion.distance_short.to_pixels(window.rem_size());
        // `max_w` caps the surface below the requested width, so center the
        // width that actually paints instead of the one that was asked for.
        let width = self
            .props
            .width
            .min(self.props.max_width.unwrap_or(self.props.width))
            .min((view_size.width - margin * 2.).max(px(0.)));
        let x = (view_size.width - width) / 2.;
        let max_height = (view_size.height - margin * 2. - layer_offset).max(px(0.));

        let base_size = window.text_style().font_size;
        let rem_size = window.rem_size();

        let mut paddings = Edges::all(px(16.));
        if let Some(pl) = self.style.padding.left {
            paddings.left = pl.to_pixels(base_size, rem_size);
        }
        if let Some(pr) = self.style.padding.right {
            paddings.right = pr.to_pixels(base_size, rem_size);
        }
        if let Some(pt) = self.style.padding.top {
            paddings.top = pt.to_pixels(base_size, rem_size);
        }
        if let Some(pb) = self.style.padding.bottom {
            paddings.bottom = pb.to_pixels(base_size, rem_size);
        }

        // The newest dialog still open owns Escape, the backdrop, and the
        // focus trap; a closing dialog keeps its layer only to finish leaving.
        let topmost = WindowState::read(window, cx)
            .active_dialogs
            .iter()
            .rposition(|dialog| !dialog.closing);
        let is_topmost = !closing && topmost == Some(layer_ix);

        anchored()
            .position(point(window_paddings.left, window_paddings.top))
            .snap_to_window()
            .child(
                div()
                    .id("dialog")
                    .test_support()
                    // A closing dialog is leaving: it must not swallow input
                    // aimed at what is already usable again beneath it.
                    .when(!closing, |this| this.occlude())
                    .w(view_size.width)
                    .h(view_size.height)
                    .when(paint_overlay, |this| {
                        this.child(div().absolute().inset_0().bg(overlay_color(true, cx)))
                    })
                    .child(
                        self.base
                            .take()
                            .expect("Dialog base host is always present")
                            .stacked_layer(self.id, layer_ix, is_topmost)
                            // Base anchors the host to the whole viewport, which includes the
                            // client-decoration shadow inset; keep it and its backdrop inside
                            // the visible window frame.
                            .top(window_paddings.top)
                            .left(window_paddings.left)
                            .w(view_size.width)
                            .h(view_size.height)
                            .focus_handle(self.focus_handle.clone())
                            .accessibility_label(self.accessible_title.clone())
                            .accessibility_description(self.accessible_description.clone())
                            .close_on_escape(self.props.keyboard && !closing)
                            .close_on_backdrop_press(self.props.overlay_closable && !closing)
                            .dismiss_below_y(TITLE_BAR_HEIGHT)
                            .when(self.props.overlay && !closing, |this| {
                                this.backdrop(
                                    div()
                                        .absolute()
                                        .size_full()
                                        .window_control_area(WindowControlArea::Drag),
                                )
                            })
                            // Until the initial focus settles, Enter reaches the
                            // host instead of the button it will focus, and the
                            // user has not seen the dialog yet.
                            .on_ok(move |event, window, cx| {
                                !closing && !initial_focus_pending.get() && on_ok(event, window, cx)
                            })
                            .on_cancel(move |event, window, cx| {
                                !closing && on_cancel(event, window, cx)
                            })
                            .on_close(move |event, window, cx| on_close(event, window, cx))
                            .request_close(move |deferred, window, cx| {
                                // A dialog already leaving must not close
                                // whatever sits below it.
                                if closing {
                                    return;
                                }
                                // By id: the callbacks that ran before this may
                                // have opened or closed a dialog themselves.
                                if deferred {
                                    WindowState::update(window, cx, |root, window, cx| {
                                        root.defer_close_dialog_by_id(id, window, cx);
                                    });
                                } else {
                                    window.close_dialog_by_id(id, cx);
                                }
                            })
                            .popup(
                                gpui_base::Positioner::corner(
                                    anchor,
                                    point(window_paddings.left + x, window_paddings.top + y),
                                )
                                .margin(margin)
                                .child(
                                    v_flex()
                                        .id("surface")
                                        .test_support()
                                        // Enter goes to the focused control
                                        // first; the host confirms otherwise.
                                        .key_context(CONTENT_CONTEXT)
                                        // A focused Input that does not take
                                        // Enter itself propagates it; turn that
                                        // into the host's Confirm so forms still
                                        // submit on Enter.
                                        .on_action(|action: &crate::input::Enter, window, cx| {
                                            if action.secondary || action.shift {
                                                cx.propagate();
                                                return;
                                            }
                                            window.dispatch_action(
                                                Box::new(Confirm { secondary: false }),
                                                cx,
                                            );
                                        })
                                        .debug_selector(move || format!("dialog-{layer_ix}"))
                                        .bg(cx.theme().tokens.background)
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .rounded(cx.theme().radius_lg)
                                        .min_h_24()
                                        .pt(paddings.top)
                                        .pb(paddings.bottom)
                                        .gap(paddings.top.max(px(8.)))
                                        .shadow(dialog_shadow(visibility))
                                        .refine_style(&self.style)
                                        .px_0()
                                        .occlude()
                                        .w(width)
                                        .when_some(self.props.max_width, |this, w| this.max_w(w))
                                        .max_h(max_height)
                                        .child(
                                            self.default_action.content(
                                                // Both this and the body clip their content. The
                                                // matching padding and negative margin leave room
                                                // for a control's focus ring, which is painted
                                                // outside its border, without moving anything.
                                                v_flex()
                                                    .flex_1()
                                                    .overflow_hidden()
                                                    .py(FOCUS_RING_WIDTH)
                                                    .my(-FOCUS_RING_WIDTH)
                                                    .gap_y_2()
                                                    .when_some(self.header, |this, header| {
                                                        this.child(
                                                            div()
                                                                .pl(paddings.left)
                                                                .pr(paddings.right)
                                                                .child(header),
                                                        )
                                                    })
                                                    .when_some(self.title, |this, title| {
                                                        this.child(
                                                            DialogTitle::new()
                                                                .pl(paddings.left)
                                                                .pr(paddings.right)
                                                                .child(title),
                                                        )
                                                    })
                                                    .when_some(
                                                        self.content_builder,
                                                        |this, builder| {
                                                            this.child(builder(
                                                                DialogContent::new()
                                                                    .gap(paddings.bottom)
                                                                    .pl(paddings.left)
                                                                    .pr(paddings.right),
                                                                window,
                                                                cx,
                                                            ))
                                                        },
                                                    )
                                                    .when(!self.children.is_empty(), |this| {
                                                        this.child(
                                                            div()
                                                                .flex_1()
                                                                .overflow_hidden()
                                                                .my(-FOCUS_RING_WIDTH)
                                                                .child(
                                                                    // Body
                                                                    v_flex()
                                                                        .size_full()
                                                                        .overflow_y_scrollbar()
                                                                        .py(FOCUS_RING_WIDTH)
                                                                        .pl(paddings.left)
                                                                        .pr(paddings.right)
                                                                        .children(self.children),
                                                                ),
                                                        )
                                                    }),
                                            ),
                                        )
                                        .when_some(self.footer, |this, footer| {
                                            this.child(self.default_action.footer(
                                                div().pl(paddings.left).pr(paddings.right),
                                                [footer],
                                            ))
                                        })
                                        .children(self.props.close_button.then(|| {
                                            let top = (paddings.top - px(10.)).max(px(8.));
                                            let right = (paddings.right - px(10.)).max(px(8.));

                                            gpui_base::DialogClose::new()
                                                .absolute()
                                                .top(top)
                                                .inset_e(right, cx)
                                                .trigger(|button| {
                                                    Button::new("close")
                                                        .with_base(button)
                                                        .small()
                                                        .ghost()
                                                        .icon(IconName::Close)
                                                        .accessibility_label("Close")
                                                })
                                        }))
                                        .when(closing, |surface| {
                                            // The shield is painted after the content, so
                                            // descendant hitboxes cannot receive input.
                                            surface
                                                .capture_any_mouse_down(|_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .capture_any_mouse_up(|_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .capture_key_down(|_, window, cx| {
                                                    window.prevent_default();
                                                    cx.stop_propagation();
                                                })
                                                .capture_key_up(|_, _, cx| cx.stop_propagation())
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .inset_0()
                                                        .occlude()
                                                        .on_any_mouse_down(|_, _, cx| {
                                                            cx.stop_propagation()
                                                        })
                                                        .on_scroll(|_, _, cx| {
                                                            cx.stop_propagation()
                                                        }),
                                                )
                                        })
                                        // Base paints its popup in a deferred pass; the
                                        // surface must apply opacity itself.
                                        .opacity(visibility)
                                        .text_selection_scope(selection_scope)
                                        .map(|surface| {
                                            if entrance == DialogEntrance::FadeSlide {
                                                let mut surface = EntranceSurface::new(
                                                    surface.into_any_element(),
                                                    travel,
                                                    window_paddings.top + margin,
                                                );
                                                surface.progress = visibility;
                                                surface.into_any_element()
                                            } else {
                                                surface.into_any_element()
                                            }
                                        }),
                                )
                                .when(
                                    entrance == DialogEntrance::SlideDown,
                                    |positioner| {
                                        positioner.position(point(
                                            window_paddings.left + x,
                                            window_paddings.top + y * visibility,
                                        ))
                                    },
                                ),
                            ),
                    )
                    .opacity(visibility),
            )
            .into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        Disableable as _,
        button::DropdownButton,
        checkbox::Checkbox,
        dialog::{AlertDialog, DialogAction, DialogClose, DialogFooter},
        menu::DropdownMenu as _,
        popover::Popover,
    };
    use gpui::{
        AppContext as _, Bounds, Context, KeyDownEvent, KeyUpEvent, Keystroke, Render,
        StatefulInteractiveElement as _, TestAppContext, VisualTestContext, size,
    };
    use std::{cell::Cell, rc::Rc};

    struct DialogHost {
        clicks: Rc<Cell<usize>>,
    }

    impl Render for DialogHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            div().size_full().child(
                // A target beneath the dialog's backdrop, so tests can observe
                // whether presses reach the application while it is covered.
                div()
                    .id("background-target")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(200.))
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
            )
        }
    }

    /// A window of `window_size` whose root renders the dialog layer, with
    /// motion reduced so the entrance animation settles on its first frame.
    pub(crate) fn window(
        cx: &mut TestAppContext,
        window_size: gpui::Size<Pixels>,
    ) -> &mut VisualTestContext {
        let (cx, _) = window_with_click_count(cx, window_size);
        cx
    }

    /// [`window`], also returning how often the click target beneath the
    /// dialog was pressed.
    fn window_with_click_count(
        cx: &mut TestAppContext,
        window_size: gpui::Size<Pixels>,
    ) -> (&mut VisualTestContext, Rc<Cell<usize>>) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_reduce_motion(true);
        });
        let clicks = Rc::new(Cell::new(0));
        let counter = clicks.clone();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| DialogHost { clicks: counter });
            crate::Root::new(view, window, cx)
        });
        cx.simulate_resize(window_size);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, clicks)
    }

    fn open(
        cx: &mut VisualTestContext,
        build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
    ) {
        cx.update(|window, cx| window.open_dialog(cx, build));
        cx.run_until_parked();
        // Mount the layer and paint the current animation sample.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// The dialog nodes in the last frame, as their role, label and
    /// description.
    #[cfg(feature = "test-support")]
    fn accessible_dialogs(window: &Window) -> Vec<(gpui::Role, Option<String>, Option<String>)> {
        let mut dialogs: Vec<_> = gpui_base::test_support::snapshots(window)
            .into_iter()
            .filter_map(|node| {
                let role = node.role()?;
                matches!(role, gpui::Role::Dialog | gpui::Role::AlertDialog).then(|| {
                    (
                        role,
                        node.label().map(str::to_owned),
                        node.description().map(str::to_owned),
                    )
                })
            })
            .collect();
        dialogs.sort_by_key(|(role, ..)| format!("{role:?}"));
        dialogs
    }

    /// A screen reader announces a dialog by its title, and an alert dialog
    /// with its description too, also when the alert is stacked on a dialog
    /// (#3595).
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_dialog_is_named_by_its_title(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(900.), px(600.)));
        open(cx, |dialog, _, _| {
            dialog
                .title("Rename file")
                .child("Enter a new name for report.csv.")
        });
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, |alert, _, _| {
                alert
                    .title(String::from("Replace existing file?"))
                    .description(SharedString::from(
                        "A file named report.csv already exists.",
                    ))
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            cx.update(|window, _| accessible_dialogs(window)),
            [
                (
                    gpui::Role::AlertDialog,
                    some("Replace existing file?"),
                    some("A file named report.csv already exists."),
                ),
                (gpui::Role::Dialog, some("Rename file"), None),
            ]
        );
    }

    /// A composed title has no text before it renders, so it does not name
    /// the dialog.
    #[test]
    fn only_plain_text_names_a_dialog() {
        assert_eq!(plain_text(&"Title").as_deref(), Some("Title"));
        assert_eq!(plain_text(&String::from("Title")).as_deref(), Some("Title"));
        assert_eq!(
            plain_text(&SharedString::from("Title")).as_deref(),
            Some("Title")
        );
        assert_eq!(plain_text(&div().child("Title")), None);
    }

    /// Draws one frame, so an exit transition samples the clock at its
    /// current value.
    fn frame(cx: &mut VisualTestContext) {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    fn surface(cx: &mut VisualTestContext, layer_ix: usize) -> Bounds<Pixels> {
        let selector = ["dialog-0", "dialog-1"][layer_ix];
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("dialog layer {layer_ix} was not painted"))
    }

    #[gpui::test]
    fn dialog_shadow_respects_the_callers_style(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(900.), px(600.)));
        let mut custom = dialog_shadow(1.).remove(0);
        custom.blur_radius = px(7.);
        for shadows in [None, Some(vec![]), Some(vec![custom])] {
            let expected = shadows.clone().unwrap_or_else(|| dialog_shadow(1.));
            open(cx, move |dialog, _, _| match &shadows {
                Some(shadows) => dialog.shadow(shadows.clone()),
                None => dialog,
            });
            cx.update(|window, _| {
                let painted = &window.rendered_scene().shadows;
                assert_eq!(painted.len(), expected.len());
                for (shadow, style) in painted.iter().zip(&expected) {
                    assert_eq!(
                        shadow.blur_radius,
                        style.blur_radius.scale(window.scale_factor())
                    );
                }
            });
            cx.update(|window, cx| window.close_dialog(cx));
            cx.run_until_parked();
        }
    }

    /// The clamp must not touch a dialog that already fits: the default width
    /// and the tenth-of-the-viewport top offset are the documented contract.
    #[gpui::test]
    fn a_dialog_that_fits_keeps_its_default_width_and_top_offset(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        open(cx, |dialog, _, _| dialog.title("Fits").child("body"));

        let bounds = surface(cx, 0);
        assert_eq!(bounds.size.width, px(448.));
        assert_eq!(bounds.origin.x, px(276.));
        assert_eq!(bounds.origin.y, px(80.));
    }

    /// `max_w` caps the surface below its requested width; the placement must
    /// use the width that actually paints, or the dialog sits off-center with
    /// a wide margin on one side and a narrow one on the other.
    #[gpui::test]
    fn a_dialog_capped_by_max_width_stays_centered(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        open(cx, |dialog, _, _| {
            dialog
                .w(px(600.))
                .max_w(px(300.))
                .title("Capped")
                .child("body")
        });

        let bounds = surface(cx, 0);
        assert_eq!(bounds.size.width, px(300.));
        assert_eq!(
            bounds.center().x,
            px(500.),
            "the capped surface should stay centered: {bounds:?}"
        );
    }

    /// A dialog wider and taller than the window must shrink to the viewport
    /// instead of running off both edges. It also gives up the usual top
    /// offset so that space is available to its content, while its footer
    /// remains inside the surface rather than clipped below it.
    #[gpui::test]
    fn a_dialog_larger_than_the_window_stays_inside_it(cx: &mut TestAppContext) {
        let viewport = size(px(400.), px(300.));
        let cx = window(cx, viewport);
        open(cx, |dialog, _, _| {
            dialog
                .w(px(800.))
                .title("Too big")
                .child(div().h(px(1000.)).child("tall body"))
                .footer(div().h(px(32.)).debug_selector(|| "footer-probe".into()))
        });

        let bounds = surface(cx, 0);
        let footer = cx.debug_bounds("footer-probe").unwrap();
        let margin = px(16.);
        assert!(
            bounds.origin.x >= margin && bounds.right() <= viewport.width - margin,
            "the dialog ran off the sides: {bounds:?}"
        );
        assert!(
            bounds.bottom() <= viewport.height - margin,
            "the dialog ran off the bottom: {bounds:?}"
        );
        assert_eq!(bounds.origin.y, margin);
        assert!(
            footer.bottom() <= bounds.bottom(),
            "the footer was clipped below the dialog: footer {footer:?}, dialog {bounds:?}"
        );
    }

    /// `Dialog::button_props` overrides only the fields it sets.
    #[gpui::test]
    fn dialog_button_props_merge_with_what_the_dialog_already_carries(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(400.), px(300.)));
        cx.update(|_, cx| {
            let dialog = Dialog::new(cx)
                .button_props(DialogButtonProps::default().cancel_text("Keep"))
                .button_props(DialogButtonProps::default().ok_text("Delete"))
                .button_props(DialogButtonProps::default().ok_variant(ButtonVariant::Danger));

            assert_eq!(dialog.button_props.ok_text.as_deref(), Some("Delete"));
            assert_eq!(dialog.button_props.cancel_text.as_deref(), Some("Keep"));
            assert_eq!(dialog.button_props.ok_variant, Some(ButtonVariant::Danger));
        });
    }

    /// Each stacked dialog steps down 16px; the deepest one must still end
    /// above the bottom margin.
    #[gpui::test]
    fn stacked_dialogs_each_fit_the_window(cx: &mut TestAppContext) {
        let viewport = size(px(400.), px(300.));
        let cx = window(cx, viewport);
        open(cx, |dialog, _, _| {
            dialog.title("First").child(div().h(px(1000.)))
        });
        open(cx, |dialog, _, _| {
            dialog.title("Second").child(div().h(px(1000.)))
        });

        let first = surface(cx, 0);
        let second = surface(cx, 1);
        assert_eq!(second.origin.y, first.origin.y + px(16.));
        assert!(first.bottom() <= viewport.height - px(16.), "{first:?}");
        assert!(second.bottom() <= viewport.height - px(16.), "{second:?}");
        assert!(second.size.height < first.size.height);
    }

    #[gpui::test]
    fn test_dialog_entrance_builder(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            assert_eq!(Dialog::new(cx).props.entrance, DialogEntrance::SlideDown);
            for entrance in [
                DialogEntrance::SlideDown,
                DialogEntrance::Fade,
                DialogEntrance::FadeSlide,
                DialogEntrance::None,
            ] {
                assert_eq!(Dialog::new(cx).entrance(entrance).props.entrance, entrance);
            }
        });
    }

    #[gpui::test]
    fn reduced_motion_displays_every_entrance_at_rest(cx: &mut TestAppContext) {
        for entrance in [
            DialogEntrance::SlideDown,
            DialogEntrance::Fade,
            DialogEntrance::FadeSlide,
            DialogEntrance::None,
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            open(cx, move |dialog, _, _| {
                dialog
                    .title("Entrance")
                    .child("body")
                    .entrance(entrance)
                    .margin_top(px(300.))
            });
            assert_eq!(surface(cx, 0).top(), px(300.));
        }
    }

    #[gpui::test]
    fn no_entrance_displays_immediately_and_keeps_keyboard_dismissal(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        open(cx, |dialog, _, _| {
            dialog
                .title("Immediate")
                .child("body")
                .entrance(DialogEntrance::None)
                .margin_top(px(300.))
        });
        assert_eq!(surface(cx, 0).top(), px(300.));
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| assert!(WindowState::read(window, cx).active_dialogs.is_empty()));
    }

    /// Closing keeps the dialog mounted until the entrance plays back out, and
    /// the dialog stops counting as active before it leaves the screen.
    #[gpui::test]
    fn closing_plays_the_entrance_backwards_before_the_dialog_unmounts(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        open(cx, |dialog, _, _| {
            dialog.title("Closing").child("body").margin_top(px(300.))
        });

        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| window.close_dialog(cx));
        frame(cx);
        // The exit starts from the resting position and the dialog is already
        // logically inactive, though it still paints.
        cx.update(|window, cx| {
            assert_eq!(WindowState::read(window, cx).active_dialogs.len(), 1);
            assert!(!window.has_active_dialog(cx));
        });
        assert_eq!(surface(cx, 0).top(), px(300.));

        // Halfway through, the surface has slid up between rest and the top.
        cx.background_executor
            .advance_clock(*ANIMATION_DURATION / 2);
        frame(cx);
        cx.update(|window, cx| assert_eq!(WindowState::read(window, cx).active_dialogs.len(), 1));
        let halfway = surface(cx, 0).top();
        assert!(
            halfway > px(0.) && halfway < px(300.),
            "the closing dialog should slide back up: {halfway:?}"
        );

        // Once the transition finishes the dialog leaves the window state.
        cx.background_executor
            .advance_clock(*ANIMATION_DURATION / 2 + Duration::from_millis(1));
        frame(cx);
        cx.update(|window, cx| {
            assert!(WindowState::read(window, cx).active_dialogs.is_empty());
            assert!(!window.has_active_dialog(cx));
        });
        assert!(cx.debug_bounds("dialog-0").is_none());
    }

    #[gpui::test]
    fn reduced_motion_closes_in_a_single_frame(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        open(cx, |dialog, _, _| dialog.title("Reduced").child("body"));
        cx.update(|window, cx| window.close_dialog(cx));
        cx.update(|window, cx| {
            assert!(WindowState::read(window, cx).active_dialogs.is_empty());
            assert!(!window.has_active_dialog(cx));
        });
    }

    #[gpui::test]
    fn zero_theme_duration_closes_fade_entrances_immediately(cx: &mut TestAppContext) {
        for entrance in [DialogEntrance::Fade, DialogEntrance::FadeSlide] {
            let cx = window(cx, size(px(1000.), px(800.)));
            cx.update(|_, cx| {
                cx.set_reduce_motion(false);
                crate::Theme::update(cx, |theme| theme.motion.duration_normal = Duration::ZERO);
            });
            open(cx, move |dialog, _, _| {
                dialog.title("Immediate").child("body").entrance(entrance)
            });
            cx.update(|window, cx| window.close_dialog(cx));
            cx.update(|window, cx| {
                assert!(WindowState::read(window, cx).active_dialogs.is_empty());
                assert!(!window.has_active_dialog(cx));
            });
        }
    }

    /// Opening a new dialog while the previous one is leaving keeps both
    /// mounted for the exit: the new dialog owns focus and survives it.
    #[gpui::test]
    fn reopening_during_the_exit_keeps_the_new_dialog(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        open(cx, |dialog, _, _| dialog.title("First").child("body"));
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| window.close_dialog(cx));
        frame(cx);

        open(cx, |dialog, _, _| dialog.title("Second").child("body"));
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            assert_eq!(state.active_dialogs.len(), 2);
            assert!(state.active_dialogs[0].closing);
            assert!(!state.active_dialogs[1].closing);
            assert!(
                state.active_dialogs[1]
                    .focus_handle()
                    .contains_focused(window, cx),
                "the reopened dialog owns focus while the old one leaves"
            );
        });

        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        // The old dialog is gone and the new one moves up to its layer.
        frame(cx);
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            assert_eq!(state.active_dialogs.len(), 1);
            assert!(!state.active_dialogs[0].closing);
            assert!(
                state.active_dialogs[0]
                    .focus_handle()
                    .contains_focused(window, cx)
            );
            assert!(window.has_active_dialog(cx));
        });
        assert_eq!(surface(cx, 0).top(), px(80.));
        assert!(cx.debug_bounds("dialog-1").is_none());
    }

    /// A dialog closed through its exit transition gives the focus back to
    /// what had it before it opened, once the transition is over.
    #[gpui::test]
    fn a_deferred_close_restores_the_focus_it_remembered(cx: &mut TestAppContext) {
        use crate::input::InputState;
        use gpui::Focusable as _;

        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        let background = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
        cx.update(|window, cx| background.focus_handle(cx).focus(window, cx));

        open(cx, |dialog, _, _| dialog.title("Closing").child("body"));
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| Dialog::defer_close_dialog(window, cx));
        frame(cx);

        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        cx.update(|window, cx| {
            assert!(
                background.focus_handle(cx).is_focused(window),
                "the focus went back to what had it before the dialog opened"
            );
        });
    }

    /// A dialog closed through its exit transition does not take the focus
    /// back when the application has given it to its own content while the
    /// transition was still running.
    #[gpui::test]
    fn a_deferred_close_keeps_a_focus_moved_during_the_exit(cx: &mut TestAppContext) {
        use crate::input::InputState;
        use gpui::Focusable as _;

        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        let before = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
        let after = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
        cx.update(|window, cx| before.focus_handle(cx).focus(window, cx));

        open(cx, |dialog, _, _| dialog.title("Closing").child("body"));
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| Dialog::defer_close_dialog(window, cx));
        frame(cx);
        // The application focuses its own content while the dialog is still
        // leaving.
        cx.update(|window, cx| after.focus_handle(cx).focus(window, cx));
        frame(cx);

        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        cx.update(|window, cx| {
            assert!(
                after.focus_handle(cx).is_focused(window),
                "the focus stayed with what the application focused during the exit"
            );
        });
    }

    /// A dialog opened while the previous one is leaving takes the place of a
    /// lone dialog, rather than stacking on the closing one and snapping into
    /// place when its exit ends.
    #[gpui::test]
    fn a_closing_dialog_does_not_offset_the_next_one(cx: &mut TestAppContext) {
        for body_height in [px(40.), px(1000.)] {
            let cx = window(cx, size(px(1000.), px(800.)));
            cx.update(|_, cx| cx.set_reduce_motion(false));
            open(cx, |dialog, _, _| dialog.title("First").child("body"));
            cx.background_executor.advance_clock(*ANIMATION_DURATION);
            frame(cx);
            cx.update(|window, cx| window.close_dialog(cx));
            frame(cx);

            open(cx, move |dialog, _, _| {
                dialog
                    .title("Second")
                    .child(div().h(body_height))
                    .entrance(DialogEntrance::None)
            });
            let during_exit = surface(cx, 1);

            cx.background_executor
                .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
            frame(cx);
            frame(cx);
            assert!(cx.debug_bounds("dialog-1").is_none());
            assert_eq!(during_exit, surface(cx, 0));
        }
    }

    /// Closing the top of a stack only removes that dialog: the one below stays
    /// mounted and becomes the active dialog for the duration of the exit.
    #[gpui::test]
    fn closing_the_top_dialog_leaves_the_one_below_mounted(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        open(cx, |dialog, _, _| dialog.title("First").child("body"));
        open(cx, |dialog, _, _| dialog.title("Second").child("body"));

        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| window.close_dialog(cx));
        frame(cx);
        cx.update(|window, cx| {
            assert_eq!(WindowState::read(window, cx).active_dialogs.len(), 2);
            assert!(window.has_active_dialog(cx));
        });
        assert!(
            cx.debug_bounds("dialog-0").is_some(),
            "the lower dialog stays"
        );
        assert!(
            cx.debug_bounds("dialog-1").is_some(),
            "the closing dialog still paints its exit"
        );

        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        cx.update(|window, cx| {
            assert_eq!(WindowState::read(window, cx).active_dialogs.len(), 1);
            assert!(window.has_active_dialog(cx));
        });
        assert!(cx.debug_bounds("dialog-0").is_some());
        assert!(cx.debug_bounds("dialog-1").is_none());
    }

    /// A leaving dialog releases input: a press that the open backdrop used to
    /// swallow now reaches the application beneath it.
    #[gpui::test]
    fn closing_dialog_does_not_block_input_beneath_it(cx: &mut TestAppContext) {
        let (cx, clicks) = window_with_click_count(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        open(cx, |dialog, _, _| {
            dialog
                .title("Closing")
                .child("body")
                .margin_top(px(300.))
                .overlay_closable(false)
        });

        // The open dialog covers the window: the backdrop stops the press
        // before it can reach the target underneath.
        let backdrop_point = point(px(100.), px(60.));
        cx.simulate_click(backdrop_point, gpui::Modifiers::default());
        assert_eq!(clicks.get(), 0, "an open dialog blocked the application");

        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| window.close_dialog(cx));
        frame(cx);
        cx.simulate_click(backdrop_point, gpui::Modifiers::default());
        assert_eq!(
            clicks.get(),
            1,
            "the closing dialog swallowed a press meant for the application"
        );
    }

    #[gpui::test]
    fn zero_theme_duration_displays_fade_entrances_immediately(cx: &mut TestAppContext) {
        for entrance in [DialogEntrance::Fade, DialogEntrance::FadeSlide] {
            let cx = window(cx, size(px(1000.), px(800.)));
            cx.update(|_, cx| {
                cx.set_reduce_motion(false);
                crate::Theme::update(cx, |theme| theme.motion.duration_normal = Duration::ZERO);
            });
            open(cx, move |dialog, _, _| {
                dialog
                    .title("Immediate")
                    .child("body")
                    .entrance(entrance)
                    .margin_top(px(300.))
            });
            assert_eq!(surface(cx, 0).top(), px(300.));
        }
    }

    #[gpui::test]
    fn alert_dialog_uses_the_same_entrance(cx: &mut TestAppContext) {
        for entrance in [
            DialogEntrance::SlideDown,
            DialogEntrance::Fade,
            DialogEntrance::FadeSlide,
            DialogEntrance::None,
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            cx.update(|window, cx| {
                let alert = crate::dialog::AlertDialog::new(cx)
                    .title("Alert")
                    .entrance(entrance);
                assert_eq!(alert.build_surface(window, cx).props.entrance, entrance);
                window.open_alert_dialog(cx, move |alert, _, _| {
                    alert.title("Alert").entrance(entrance)
                });
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(surface(cx, 0).top(), px(80.));
        }
    }

    /// Closing fades the surface itself, not only the layer: the base host
    /// paints in a deferred pass, where ancestor opacity no longer applies.
    #[gpui::test]
    fn closing_fades_the_dialog_surface(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        open(cx, |dialog, _, _| {
            dialog
                .title("Fading")
                .child("body")
                .margin_top(px(300.))
                .entrance(DialogEntrance::Fade)
        });
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| window.close_dialog(cx));
        frame(cx);
        assert_eq!(
            surface_alpha(cx),
            1.0,
            "the exit should start fully visible"
        );

        cx.background_executor
            .advance_clock(Duration::from_millis(90));
        frame(cx);
        let alpha = surface_alpha(cx);
        assert!(
            alpha > 0.0 && alpha < 1.0,
            "the closing surface should fade, but its background is {alpha}"
        );
    }

    #[gpui::test]
    fn closing_during_entrance_reverses_from_the_current_sample(cx: &mut TestAppContext) {
        for entrance in [
            DialogEntrance::SlideDown,
            DialogEntrance::Fade,
            DialogEntrance::FadeSlide,
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            cx.update(|_, cx| cx.set_reduce_motion(false));
            open(cx, move |dialog, _, _| {
                dialog
                    .title("Interrupted")
                    .child("body")
                    .margin_top(px(300.))
                    .entrance(entrance)
            });
            cx.background_executor
                .advance_clock(Duration::from_millis(40));
            frame(cx);
            let before = surface(cx, 0);
            let alpha = surface_alpha(cx);
            assert!(alpha > 0. && alpha < 1.);
            cx.update(|window, cx| window.close_dialog(cx));
            frame(cx);
            assert_eq!(surface(cx, 0), before, "{entrance:?} jumped on close");
            assert!((surface_alpha(cx) - alpha).abs() < 0.001);
            cx.background_executor
                .advance_clock(Duration::from_millis(20));
            frame(cx);
            assert!(surface_alpha(cx) < alpha);
            assert!(surface(cx, 0).top() <= before.top());
        }
    }

    #[gpui::test]
    fn exiting_content_rejects_clicks_focus_and_text_input(cx: &mut TestAppContext) {
        use crate::input::{Input, InputState};
        use gpui::Focusable as _;

        for deferred in [false, true] {
            let cx = window(cx, size(px(1000.), px(800.)));
            let input = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
            let clicks = Rc::new(Cell::new(0));
            let counter = clicks.clone();
            let field = input.clone();
            cx.update(|_, cx| cx.set_reduce_motion(false));
            open(cx, move |dialog, _, _| {
                let counter = counter.clone();
                dialog
                    .title("Form")
                    .child(
                        div()
                            .debug_selector(|| "exit-input".into())
                            .child(Input::new(&field)),
                    )
                    .footer(
                        div().debug_selector(|| "exit-button".into()).child(
                            Button::new("custom")
                                .label("Custom action")
                                .w_full()
                                .on_click(move |_, _, _| counter.set(counter.get() + 1)),
                        ),
                    )
            });
            cx.background_executor.advance_clock(*ANIMATION_DURATION);
            frame(cx);
            let button = cx.debug_bounds("exit-button").unwrap().center();
            cx.simulate_click(button, gpui::Modifiers::default());
            assert_eq!(clicks.get(), 1);
            cx.update(|window, cx| input.focus_handle(cx).focus(window, cx));
            cx.simulate_input("before");
            assert_eq!(input.read_with(cx, |input, _| input.value()), "before");
            cx.update(|window, cx| {
                if deferred {
                    Dialog::defer_close_dialog(window, cx);
                } else {
                    window.close_dialog(cx);
                }
            });
            frame(cx);
            let button = cx.debug_bounds("exit-button").unwrap().center();
            cx.simulate_click(button, gpui::Modifiers::default());
            assert_eq!(clicks.get(), 1, "a closing footer button ran its callback");
            let field = cx.debug_bounds("exit-input").unwrap().center();
            cx.simulate_click(field, gpui::Modifiers::default());
            cx.simulate_input("after");
            assert_eq!(input.read_with(cx, |input, _| input.value()), "before");
            for key in ["tab", "shift-tab"] {
                cx.simulate_keystrokes(key);
                frame(cx);
                cx.update(|window, cx| assert!(!input.focus_handle(cx).is_focused(window)));
            }
            // Keyboard/a11y focus requests must not revive the exiting scope.
            cx.update(|window, cx| input.focus_handle(cx).focus(window, cx));
            frame(cx);
            cx.update(|window, cx| assert!(!input.focus_handle(cx).is_focused(window)));
            cx.simulate_input("after");
            assert_eq!(input.read_with(cx, |input, _| input.value()), "before");
        }
    }

    /// Opening a dialog puts focus on its first control, so typing goes
    /// straight into the form (#2068).
    #[gpui::test]
    fn opening_focuses_the_first_input(cx: &mut TestAppContext) {
        use crate::input::{Input, InputState};
        use gpui::Focusable as _;

        let cx = window(cx, size(px(1000.), px(800.)));
        let input = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
        let field = input.clone();
        open(cx, move |dialog, _, _| {
            dialog
                .title("Rename")
                .child(Input::new(&field))
                .footer(Button::new("save").label("Save"))
        });
        cx.update(|window, cx| assert!(input.focus_handle(cx).is_focused(window)));
        cx.simulate_input("draft");
        assert_eq!(input.read_with(cx, |input, _| input.value()), "draft");
    }

    /// The focused input's ring is painted outside its border; the dialog's
    /// clipped body must leave room for it rather than cut its top and bottom.
    #[gpui::test]
    fn focus_ring_is_not_clipped_by_the_body(cx: &mut TestAppContext) {
        use crate::input::{Input, InputState};

        let cx = window(cx, size(px(1000.), px(800.)));
        let input = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
        open(cx, move |dialog, _, _| {
            dialog
                .title("Rename")
                .child(Input::new(&input))
                .footer(Button::new("save").label("Save"))
        });
        // Let the entrance finish so the surface is at its resting size.
        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        let ring = cx
            .debug_bounds("focus-ring")
            .expect("the focused input draws its ring");
        let scale = cx.update(|window, _| window.scale_factor());
        let (top, bottom) = (
            f32::from(ring.top()) * scale,
            f32::from(ring.bottom()) * scale,
        );
        // A rounded border is painted as several slices, each masked to its
        // band; together they must reach the ring's top and bottom edges.
        let (mask_top, mask_bottom) = cx.update(|window, _| {
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    (quad.bounds.origin.y.0 - top).abs() < 1.0
                        && (quad.bounds.bottom().0 - bottom).abs() < 1.0
                        && quad.border_widths.top.0 > 0.0
                })
                .map(|quad| quad.content_mask.bounds)
                .fold((f32::MAX, f32::MIN), |(lo, hi), mask| {
                    (lo.min(mask.origin.y.0), hi.max(mask.bottom().0))
                })
        });
        assert!(
            mask_top <= top + 0.5 && mask_bottom >= bottom - 0.5,
            "ring {top}..{bottom} is clipped to {mask_top}..{mask_bottom}"
        );
    }

    /// Without a text field, the first button in the tab order takes focus;
    /// the close button, painted last, does not.
    #[gpui::test]
    fn opening_focuses_the_first_button(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let (cancel, ok) = cx.update(|_, cx| (cx.focus_handle(), cx.focus_handle()));
        let (first, second) = (cancel.clone(), ok.clone());
        open(cx, move |dialog, _, _| {
            dialog.title("Delete?").child("body").footer(
                div()
                    .child(Button::new("cancel").label("Cancel").track_focus(&first))
                    .child(Button::new("ok").label("Delete").track_focus(&second)),
            )
        });
        cx.update(|window, _| {
            assert!(cancel.is_focused(window));
            assert!(!ok.is_focused(window));
        });
    }

    /// The button a dialog focuses on opening draws no focus ring, because
    /// the user did not move focus there; the ring shows once they press Tab.
    #[gpui::test]
    fn the_button_focused_on_opening_shows_its_ring_only_after_tab(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let (cancel, ok) = cx.update(|_, cx| (cx.focus_handle(), cx.focus_handle()));
        let (first, second) = (cancel.clone(), ok.clone());
        open(cx, move |dialog, _, _| {
            dialog.title("Delete?").child("body").footer(
                div()
                    .child(Button::new("cancel").label("Cancel").track_focus(&first))
                    .child(Button::new("ok").label("Delete").track_focus(&second)),
            )
        });
        cx.update(|window, _| assert!(cancel.is_focused(window)));
        assert!(
            cx.debug_bounds("focus-ring").is_none(),
            "the button focused on opening draws no ring"
        );

        cx.simulate_keystrokes("tab");
        frame(cx);
        cx.update(|window, _| assert!(ok.is_focused(window)));
        assert!(
            cx.debug_bounds("focus-ring").is_some(),
            "the button reached with Tab draws its ring"
        );
    }

    /// A control the application focuses while opening the dialog keeps
    /// focus instead of being moved to the first one.
    #[gpui::test]
    fn opening_keeps_focus_the_application_chose(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let (first, chosen) = cx.update(|_, cx| (cx.focus_handle(), cx.focus_handle()));
        let (first_button, chosen_button) = (first.clone(), chosen.clone());
        let focus = chosen.clone();
        cx.update(move |window, cx| {
            window.open_dialog(cx, move |dialog, _, _| {
                dialog.title("Choose").footer(
                    div()
                        .child(
                            Button::new("first")
                                .label("First")
                                .track_focus(&first_button),
                        )
                        .child(
                            Button::new("chosen")
                                .label("Chosen")
                                .track_focus(&chosen_button),
                        ),
                )
            });
            focus.focus(window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, _| {
            assert!(chosen.is_focused(window));
            assert!(!first.is_focused(window));
        });
    }

    /// A dialog with nothing focusable keeps focus on itself, so Escape and
    /// the dialog's actions still reach it.
    #[gpui::test]
    fn opening_without_controls_keeps_the_dialog_focused(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        open(cx, |dialog, _, _| {
            dialog.close_button(false).child("Read only")
        });
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            assert!(state.active_dialogs[0].focus_handle().is_focused(window));
        });
    }

    /// Closing returns focus to what held it before the dialog opened, after
    /// focus had moved to a control inside.
    #[gpui::test]
    fn closing_restores_focus_after_initial_focus(cx: &mut TestAppContext) {
        use crate::input::{Input, InputState};
        use gpui::Focusable as _;

        let cx = window(cx, size(px(1000.), px(800.)));
        let background = cx.update(|_, cx| cx.focus_handle());
        cx.update(|window, cx| background.focus(window, cx));
        let input = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
        let field = input.clone();
        open(cx, move |dialog, _, _| {
            dialog.title("Rename").child(Input::new(&field))
        });
        cx.update(|window, cx| assert!(input.focus_handle(cx).is_focused(window)));

        cx.update(|window, cx| window.close_dialog(cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, _| assert!(background.is_focused(window)));
    }

    /// When the focused control leaves the tree, as in a section switch,
    /// focus returns to the dialog, so Escape still closes it.
    #[gpui::test]
    fn removing_the_focused_control_keeps_escape_working(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let button = cx.update(|_, cx| cx.focus_handle());
        let show_button = Rc::new(Cell::new(true));
        let (tracked, shown) = (button.clone(), show_button.clone());
        open(cx, move |dialog, _, _| {
            dialog
                .title("Settings")
                .child(div().when(shown.get(), |this| {
                    this.child(Button::new("theme").label("Theme").track_focus(&tracked))
                }))
        });
        cx.update(|window, _| assert!(button.is_focused(window)));

        show_button.set(false);
        frame(cx);
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            assert!(state.active_dialogs[0].focus_handle().is_focused(window));
        });

        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| assert!(WindowState::read(window, cx).active_dialogs.is_empty()));
    }

    /// Focus lost inside a dialog goes to the closest focusable ancestor that
    /// is still rendered, such as a panel the application tracks, before the
    /// dialog itself.
    #[gpui::test]
    fn removing_the_focused_control_focuses_its_closest_remaining_ancestor(
        cx: &mut TestAppContext,
    ) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let (panel, button) = cx.update(|_, cx| (cx.focus_handle(), cx.focus_handle()));
        let show_button = Rc::new(Cell::new(true));
        let (tracked_panel, tracked_button, shown) =
            (panel.clone(), button.clone(), show_button.clone());
        open(cx, move |dialog, window, _| {
            let panel_focused = tracked_panel.is_focused(window);
            dialog.title("Settings").child(
                div()
                    .track_focus(&tracked_panel)
                    .when(panel_focused, |this| {
                        this.child(div().size_1().debug_selector(|| "panel-focused".into()))
                    })
                    .when(shown.get(), |this| {
                        this.child(
                            Button::new("theme")
                                .label("Theme")
                                .track_focus(&tracked_button),
                        )
                    }),
            )
        });
        cx.update(|window, _| assert!(button.is_focused(window)));

        show_button.set(false);
        frame(cx);
        cx.update(|window, _| assert!(panel.is_focused(window)));
        assert!(
            cx.debug_bounds("panel-focused").is_some(),
            "a frame is drawn with the recovered focus"
        );
    }

    /// Confirming a dialog stacked on another gives the focus back to the
    /// control that opened it once the exit transition ends, rather than to
    /// the dialog below.
    #[gpui::test]
    fn a_deferred_close_above_a_dialog_returns_focus_to_its_trigger(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        let trigger = cx.update(|_, cx| cx.focus_handle());
        let tracked = trigger.clone();
        open(cx, move |dialog, _, _| {
            dialog
                .title("Below")
                .child(Button::new("trigger").label("Delete").track_focus(&tracked))
        });
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| trigger.focus(window, cx));
        frame(cx);

        open(cx, |dialog, _, _| dialog.title("Confirm").child("body"));
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| Dialog::defer_close_dialog(window, cx));
        frame(cx);
        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        cx.update(|window, _| assert!(trigger.is_focused(window)));
    }

    /// Confirming a dialog opened from a sheet gives the focus back to the
    /// control in the sheet that opened it, rather than to the sheet.
    #[gpui::test]
    fn a_deferred_close_above_a_sheet_returns_focus_to_its_trigger(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        let trigger = cx.update(|_, cx| cx.focus_handle());
        let tracked = trigger.clone();
        cx.update(|window, cx| {
            window.open_sheet(cx, move |sheet, _, _| {
                sheet
                    .title("Variables")
                    .child(Button::new("trigger").label("Delete").track_focus(&tracked))
            })
        });
        frame(cx);
        cx.update(|window, cx| trigger.focus(window, cx));
        frame(cx);

        open(cx, |dialog, _, _| dialog.title("Confirm").child("body"));
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        cx.update(|window, cx| Dialog::defer_close_dialog(window, cx));
        frame(cx);
        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        cx.update(|window, _| assert!(trigger.is_focused(window)));
    }

    /// When confirming removes the control that opened the dialog, as a
    /// "Delete this row?" confirmation does, focus goes to the sheet below
    /// once the exit transition ends, so Escape still closes it.
    #[gpui::test]
    fn a_deferred_close_that_removes_its_trigger_focuses_the_sheet(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        let trigger = cx.update(|_, cx| cx.focus_handle());
        let show_trigger = Rc::new(Cell::new(true));
        let (tracked, shown) = (trigger.clone(), show_trigger.clone());
        cx.update(|window, cx| {
            window.open_sheet(cx, move |sheet, _, _| {
                sheet
                    .title("Variables")
                    .child(div().when(shown.get(), |this| {
                        this.child(Button::new("trigger").label("Delete").track_focus(&tracked))
                    }))
            })
        });
        frame(cx);
        cx.update(|window, cx| trigger.focus(window, cx));
        frame(cx);

        open(cx, |dialog, _, _| {
            dialog.title("Delete this row?").child("body")
        });
        cx.background_executor.advance_clock(*ANIMATION_DURATION);
        frame(cx);
        show_trigger.set(false);
        cx.update(|window, cx| Dialog::defer_close_dialog(window, cx));
        frame(cx);
        cx.background_executor
            .advance_clock(*ANIMATION_DURATION + Duration::from_millis(1));
        frame(cx);
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            let sheet = state
                .active_sheet
                .as_ref()
                .expect("the sheet is still open");
            assert!(sheet.focus_handle().is_focused(window));
        });

        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| assert!(WindowState::read(window, cx).active_sheet.is_none()));
    }

    /// A sheet keeps focus on itself when it opens. When a control the user
    /// focused leaves the tree, as when a list rebuilds its rows, focus
    /// returns to the sheet, so Escape still closes it.
    #[gpui::test]
    fn removing_the_focused_control_in_a_sheet_keeps_escape_working(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let button = cx.update(|_, cx| cx.focus_handle());
        let show_button = Rc::new(Cell::new(true));
        let (tracked, shown) = (button.clone(), show_button.clone());
        cx.update(|window, cx| {
            window.open_sheet(cx, move |sheet, _, _| {
                sheet
                    .title("Variables")
                    .child(div().when(shown.get(), |this| {
                        this.child(Button::new("row").label("Row").track_focus(&tracked))
                    }))
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| button.focus(window, cx));
        frame(cx);
        cx.update(|window, _| assert!(button.is_focused(window)));

        show_button.set(false);
        frame(cx);
        cx.update(|window, cx| {
            let state = WindowState::read(window, cx);
            let sheet = state
                .active_sheet
                .as_ref()
                .expect("the sheet is still open");
            assert!(sheet.focus_handle().is_focused(window));
        });

        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| assert!(WindowState::read(window, cx).active_sheet.is_none()));
    }

    /// The most opaque background painted at the surface's current bounds.
    fn surface_alpha(cx: &mut VisualTestContext) -> f32 {
        let bounds = cx.debug_bounds("dialog-0").unwrap();
        let scale = cx.update(|window, _| window.scale_factor());
        let left = f32::from(bounds.origin.x) * scale;
        let top = f32::from(bounds.origin.y) * scale;
        let width = f32::from(bounds.size.width) * scale;
        let height = f32::from(bounds.size.height) * scale;
        cx.update(|window, _| {
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    (quad.bounds.origin.x.0 - left).abs() < 1.0
                        && (quad.bounds.origin.y.0 - top).abs() < 1.0
                        && (quad.bounds.size.width.0 - width).abs() < 1.0
                        && (quad.bounds.size.height.0 - height).abs() < 1.0
                })
                .filter_map(|quad| quad.background.as_solid().map(|color| color.a))
                .fold(0.0_f32, f32::max)
        })
    }

    /// The dim behind a dialog fades with the surface on the way in, as it
    /// already does on the way out. The backdrop paints in the base's deferred
    /// pass, where the layer's own opacity no longer applies, so the entrance
    /// must paint the dim itself instead of leaving it at full strength.
    #[gpui::test]
    fn the_backdrop_fades_in_with_the_surface(cx: &mut TestAppContext) {
        for entrance in [
            DialogEntrance::SlideDown,
            DialogEntrance::Fade,
            DialogEntrance::FadeSlide,
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            cx.update(|_, cx| cx.set_reduce_motion(false));
            open(cx, move |dialog, _, _| {
                dialog.title("Fading").child("body").entrance(entrance)
            });
            cx.background_executor
                .advance_clock(Duration::from_millis(20));
            frame(cx);

            let surface = surface_alpha(cx);
            let overlay = cx.update(|_, cx| cx.theme().overlay.a);
            let backdrop = backdrop_alpha(cx);
            assert!(
                surface < 0.95,
                "{entrance:?} should still be entering, surface alpha {surface}"
            );
            assert!(
                (backdrop - overlay * surface).abs() < 0.002,
                "{entrance:?}: the backdrop must fade with the surface, \
                 backdrop {backdrop}, overlay {overlay}, surface {surface}"
            );
        }
    }

    /// The alpha of the dim painted behind the dialog, sampled in a corner the
    /// surface and its shadow never reach.
    fn backdrop_alpha(cx: &mut VisualTestContext) -> f32 {
        let scale = cx.update(|window, _| window.scale_factor());
        let at = point(px(5.), px(5.));
        let (x, y) = (f32::from(at.x) * scale, f32::from(at.y) * scale);
        cx.update(|window, _| {
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    x >= quad.bounds.origin.x.0
                        && x <= quad.bounds.right().0
                        && y >= quad.bounds.origin.y.0
                        && y <= quad.bounds.bottom().0
                })
                .filter_map(|quad| quad.background.as_solid().map(|color| color.a))
                .filter(|alpha| *alpha < 1.0)
                .fold(0.0_f32, f32::max)
        })
    }

    /// Presses `key` as the platform delivers it: a key down followed by the
    /// matching key up, which is where a focused control's native activation
    /// happens.
    fn press_key(cx: &mut VisualTestContext, key: &str) {
        let keystroke =
            cx.update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    /// Enter belongs to a focused control inside a dialog, exactly like Space:
    /// it must activate the control, not confirm the dialog around it.
    #[gpui::test]
    fn enter_activates_a_focused_control_instead_of_confirming(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let clicked = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        let click_cb = clicked.clone();
        let button_focus = cx.update(|_, cx| cx.focus_handle());
        let tracked = button_focus.clone();
        open(cx, move |dialog, _, _| {
            let confirm_cb = confirm_cb.clone();
            let click_cb = click_cb.clone();
            let tracked = tracked.clone();
            dialog
                .title("Rename")
                .on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    true
                })
                .footer(
                    div().child(
                        Button::new("dialog-body-action")
                            .label("Action")
                            .track_focus(&tracked)
                            .on_click(move |_, _, _| click_cb.set(click_cb.get() + 1)),
                    ),
                )
        });
        cx.update(|window, cx| button_focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        press_key(cx, "space");
        assert_eq!(clicked.get(), 1, "space activates the focused button");

        press_key(cx, "enter");
        assert_eq!(clicked.get(), 2, "enter activates the focused button");
        assert_eq!(confirmed.get(), 0, "enter does not confirm the dialog");
    }

    /// The content context only outranks the host where a control lives: with
    /// nothing focusable inside, Enter still confirms the dialog.
    #[gpui::test]
    fn enter_confirms_the_dialog_when_the_host_holds_focus(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        open(cx, move |dialog, _, _| {
            let confirm_cb = confirm_cb.clone();
            dialog
                .close_button(false)
                .title("Confirm")
                .on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    true
                })
                .child("Read only")
        });

        press_key(cx, "enter");
        assert_eq!(
            confirmed.get(),
            1,
            "the dialog confirms when it holds focus"
        );
    }

    /// A dialog that confirms closes itself, whatever `on_ok` opened or closed
    /// meanwhile.
    #[gpui::test]
    fn confirming_closes_the_confirmed_dialog(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let titles = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            ["base", "first", "second"]
                .into_iter()
                .filter(|title| cx.debug_bounds(title).is_some())
                .collect::<Vec<_>>()
        };
        let body = |name: &'static str| div().debug_selector(move || name.into()).child(name);

        open(cx, move |dialog, _, _| dialog.child(body("base")));
        // The next question comes up in place of the first.
        open(cx, move |dialog, _, _| {
            dialog
                .close_button(false)
                .child(body("first"))
                .on_ok(move |_, window, cx| {
                    window.open_dialog(cx, move |dialog, _, _| dialog.child(body("second")));
                    true
                })
        });
        assert_eq!(titles(cx), ["base", "first"]);
        press_key(cx, "enter");
        assert_eq!(titles(cx), ["base", "second"]);
        press_key(cx, "escape");
        assert_eq!(titles(cx), ["base"]);

        // One that closes itself does not take the dialog below with it.
        open(cx, move |dialog, _, _| {
            dialog
                .close_button(false)
                .child(body("first"))
                .on_ok(|_, window, cx| {
                    window.close_dialog(cx);
                    true
                })
        });
        press_key(cx, "enter");
        assert_eq!(titles(cx), ["base"]);
    }

    /// Opens a confirm alert, presses `keys` in it, and returns how many times
    /// it was confirmed and canceled.
    fn press_in_confirm_alert(
        cx: &mut VisualTestContext,
        keys: &[&str],
        build: impl Fn(AlertDialog) -> AlertDialog + 'static,
    ) -> (usize, usize) {
        let ok = Rc::new(Cell::new(0usize));
        let cancel = Rc::new(Cell::new(0usize));
        let ok_cb = ok.clone();
        let cancel_cb = cancel.clone();
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, move |alert, _, _| {
                let ok_cb = ok_cb.clone();
                let cancel_cb = cancel_cb.clone();
                build(alert.title("Continue?").confirm())
                    .on_ok(move |_, _, _| {
                        ok_cb.set(ok_cb.get() + 1);
                        true
                    })
                    .on_cancel(move |_, _, _| {
                        cancel_cb.set(cancel_cb.get() + 1);
                        true
                    })
            })
        });
        cx.run_until_parked();
        frame(cx);
        frame(cx);
        assert!(
            cx.debug_bounds("focus-ring").is_none(),
            "the button focused on opening draws no ring"
        );
        for key in keys {
            press_key(cx, key);
            frame(cx);
        }
        (ok.get(), cancel.get())
    }

    /// The primary OK button is the default action of a confirm alert, so it
    /// takes focus on opening and Enter confirms.
    #[gpui::test]
    fn enter_confirms_an_alert_with_a_primary_ok_button(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        assert_eq!(
            press_in_confirm_alert(cx, &["enter"], |alert| alert),
            (1, 0)
        );
    }

    /// Cancel stays reachable with Tab and keeps the Enter that activates it.
    #[gpui::test]
    fn enter_on_the_cancel_button_reached_with_tab_cancels(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        assert_eq!(
            press_in_confirm_alert(cx, &["shift-tab", "enter"], |alert| alert),
            (0, 1)
        );
    }

    /// A destructive OK button is not the default action: Cancel takes focus,
    /// so a stray Enter backs out instead of running it.
    #[gpui::test]
    fn enter_cancels_an_alert_with_a_danger_ok_button(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        assert_eq!(
            press_in_confirm_alert(cx, &["enter"], |alert| alert
                .ok_variant(ButtonVariant::Danger)),
            (0, 1)
        );
    }

    /// A control in the body still takes focus before the footer buttons.
    #[gpui::test]
    fn opening_a_confirm_alert_focuses_a_control_in_its_body_first(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let clicked = Rc::new(Cell::new(0usize));
        let click_cb = clicked.clone();
        let result = press_in_confirm_alert(cx, &["enter"], move |alert| {
            let click_cb = click_cb.clone();
            alert.child(
                Button::new("details")
                    .label("Details")
                    .on_click(move |_, _, _| click_cb.set(click_cb.get() + 1)),
            )
        });
        assert_eq!((clicked.get(), result), (1, (0, 0)));
    }

    /// A "Don't ask again" checkbox beside the buttons, as a confirmation the
    /// user can turn off places it, with `action` as the confirm button.
    fn footer_with_checkbox(toggled: Rc<Cell<usize>>, action: Button) -> DialogFooter {
        DialogFooter::new()
            .child(
                Checkbox::new("dont-ask-again")
                    .label("Don't ask again")
                    .on_click(move |_, _, _| toggled.set(toggled.get() + 1)),
            )
            .child(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|button| button.label("Cancel")))
                    .child(DialogAction::new().child(action)),
            )
    }

    /// The primary button of a custom footer is the default action too, even
    /// after a checkbox: Enter confirms instead of toggling it.
    #[gpui::test]
    fn enter_confirms_an_alert_with_a_checkbox_in_its_footer(cx: &mut TestAppContext) {
        for (keys, expected) in [
            (&["enter"][..], (0, (1, 0))),
            (&["shift-tab", "enter"][..], (0, (0, 1))),
            (&["shift-tab", "shift-tab", "enter"][..], (1, (0, 0))),
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            let toggled = Rc::new(Cell::new(0usize));
            let toggle_cb = toggled.clone();
            let result = press_in_confirm_alert(cx, keys, move |alert| {
                alert.footer(footer_with_checkbox(
                    toggle_cb.clone(),
                    Button::new("submit").primary().label("OK"),
                ))
            });
            assert_eq!((toggled.get(), result), expected, "{keys:?}");
        }
    }

    /// The default action needs no `DialogAction` around it: a footer built
    /// from plain buttons focuses its primary one as well.
    #[gpui::test]
    fn enter_runs_the_plain_primary_button_of_a_footer(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let clicked = Rc::new(Cell::new((0usize, 0usize)));
        let (other, primary) = (clicked.clone(), clicked.clone());
        press_in_confirm_alert(cx, &["enter"], move |alert| {
            let (other, primary) = (other.clone(), primary.clone());
            alert.footer(
                div()
                    .child(
                        Button::new("other")
                            .label("Other")
                            .on_click(move |_, _, _| other.set((other.get().0 + 1, other.get().1))),
                    )
                    .child(
                        Button::new("continue")
                            .primary()
                            .label("Continue")
                            .on_click(move |_, _, _| {
                                primary.set((primary.get().0, primary.get().1 + 1))
                            }),
                    ),
            )
        });
        assert_eq!(clicked.get(), (0, 1));
    }

    /// A button placed inside `DialogClose` or `DialogAction` runs that
    /// wrapper from the keyboard as it does from a click.
    #[gpui::test]
    fn keys_on_a_wrapped_footer_button_run_its_wrapper(cx: &mut TestAppContext) {
        for with_handler in [false, true] {
            for (keys, expected) in [
                (&["enter"][..], (1, 0)),
                (&["space"][..], (1, 0)),
                (&["shift-tab", "enter"][..], (0, 1)),
                (&["shift-tab", "space"][..], (0, 1)),
            ] {
                let cx = window(cx, size(px(1000.), px(800.)));
                let clicked = Rc::new(Cell::new(0usize));
                let click_cb = clicked.clone();
                let result = press_in_confirm_alert(cx, keys, move |alert| {
                    let button = |id: &'static str| {
                        let click_cb = click_cb.clone();
                        Button::new(id).label(id).when(with_handler, |button| {
                            button.on_click(move |_, _, _| click_cb.set(click_cb.get() + 1))
                        })
                    };
                    alert.footer(
                        DialogFooter::new()
                            .child(DialogClose::new().child(button("cancel")))
                            .child(DialogAction::new().child(button("submit").primary())),
                    )
                });
                assert_eq!(
                    (clicked.get(), result),
                    (usize::from(with_handler), expected),
                    "{keys:?} with_handler={with_handler}"
                );
            }
        }
    }

    /// Opens a dialog whose footer sits inside its `content`, with `action` as
    /// the confirm button. Returns how often it was confirmed and canceled.
    fn open_with_footer_in_content(
        cx: &mut VisualTestContext,
        action: impl Fn() -> Button + 'static,
    ) -> Rc<Cell<(usize, usize)>> {
        let result = Rc::new(Cell::new((0, 0)));
        let counts = result.clone();
        let action = Rc::new(action);
        open(cx, move |dialog, _, _| {
            let (ok, cancel) = (counts.clone(), counts.clone());
            let action = action.clone();
            dialog
                .content(move |content, _, _| {
                    content.child(
                        DialogFooter::new()
                            .child(DialogClose::new().child(Button::new("cancel").label("Cancel")))
                            .child(DialogAction::new().child(action())),
                    )
                })
                .on_ok(move |_, _, _| {
                    ok.set((ok.get().0 + 1, ok.get().1));
                    false
                })
                .on_cancel(move |_, _, _| {
                    cancel.set((cancel.get().0, cancel.get().1 + 1));
                    false
                })
        });
        frame(cx);
        result
    }

    /// A footer placed in the content follows the same rule as one passed to
    /// `footer`.
    #[gpui::test]
    fn a_footer_in_the_content_focuses_its_primary_button(cx: &mut TestAppContext) {
        let primary: fn() -> Button = || Button::new("submit").primary().label("OK");
        let danger: fn() -> Button = || Button::new("submit").danger().label("Delete");
        for (action, keys, expected) in [
            (primary, &["enter"][..], (1, 0)),
            (primary, &["shift-tab", "enter"][..], (0, 1)),
            (danger, &["enter"][..], (0, 1)),
            (danger, &["tab", "enter"][..], (1, 0)),
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            let result = open_with_footer_in_content(cx, action);
            for key in keys {
                press_key(cx, key);
                frame(cx);
            }
            assert_eq!(result.get(), expected, "{keys:?}");
        }
    }

    /// A key pressed on a wrapped button is forgotten once focus leaves it, so
    /// releasing another key there later does not run the wrapper.
    #[gpui::test]
    fn moving_focus_during_a_press_cancels_it(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        // GPUI reports a blur only in the active window.
        cx.update(|window, _| window.activate_window());
        let result =
            open_with_footer_in_content(cx, || Button::new("submit").primary().label("OK"));
        let down = |cx: &mut VisualTestContext, key: &'static str| {
            cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            });
            frame(cx);
        };
        let up = |cx: &mut VisualTestContext, key: &'static str| {
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).unwrap(),
            });
            frame(cx);
        };
        down(cx, "enter");
        down(cx, "shift-tab");
        up(cx, "enter");
        down(cx, "tab");
        up(cx, "tab");
        assert_eq!(result.get(), (0, 0));

        down(cx, "enter");
        down(cx, "shift-tab");
        down(cx, "tab");
        up(cx, "enter");
        assert_eq!(result.get(), (0, 0));

        press_key(cx, "enter");
        assert_eq!(result.get(), (1, 0), "a fresh press confirms");
    }

    /// A confirm button that is disabled while it holds focus, as one that is
    /// submitting, does not confirm again.
    #[gpui::test]
    fn a_disabled_footer_button_that_keeps_focus_does_not_confirm(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let disabled = Rc::new(Cell::new(false));
        let result = open_with_footer_in_content(cx, {
            let disabled = disabled.clone();
            move || {
                Button::new("submit")
                    .primary()
                    .disabled(disabled.get())
                    .label("OK")
            }
        });
        press_key(cx, "enter");
        assert_eq!(result.get(), (1, 0));

        disabled.set(true);
        frame(cx);
        for key in ["enter", "space"] {
            press_key(cx, key);
            frame(cx);
            assert_eq!(result.get(), (1, 0), "{key}");
        }
    }

    /// The half of a split button that opens its menu is not the default action.
    #[gpui::test]
    fn enter_runs_the_action_of_a_primary_split_button(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let saved = Rc::new(Cell::new(0usize));
        let save_cb = saved.clone();
        press_in_confirm_alert(cx, &["enter"], move |alert| {
            let save_cb = save_cb.clone();
            alert.footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|button| button.label("Cancel")))
                    .child(
                        DropdownButton::new("save")
                            .primary()
                            .button(
                                Button::new("save-now")
                                    .label("Save")
                                    .on_click(move |_, _, _| save_cb.set(save_cb.get() + 1)),
                            )
                            .dropdown_menu(|menu, _, _| menu),
                    ),
            )
        });
        assert_eq!(saved.get(), 1);
    }

    /// A primary button that opens a menu or popover commits nothing, so the
    /// first control of the footer keeps focus.
    #[gpui::test]
    fn a_primary_popup_trigger_is_not_the_default_action(cx: &mut TestAppContext) {
        fn more() -> Button {
            Button::new("more").primary().label("More")
        }
        let triggers: [fn() -> AnyElement; 2] = [
            || more().dropdown_menu(|menu, _, _| menu).into_any_element(),
            || {
                Popover::new("more-popover")
                    .trigger(more())
                    .into_any_element()
            },
        ];
        for trigger in triggers {
            let cx = window(cx, size(px(1000.), px(800.)));
            let result = press_in_confirm_alert(cx, &["enter"], move |alert| {
                alert.footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|button| button.label("Cancel")))
                        .child(trigger()),
                )
            });
            assert_eq!(result, (0, 1));
        }
    }

    /// Looking for the default action must not make the views behind the
    /// dialog render again with it.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn a_dialog_leaves_a_page_with_a_primary_button_retained(cx: &mut TestAppContext) {
        struct Page(Rc<Cell<usize>>);

        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                Button::new("page-action").primary().label("Save")
            }
        }

        struct Ticker(usize);

        impl Render for Ticker {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(self.0.to_string())
            }
        }

        cx.update(|cx| {
            crate::init(cx);
            cx.set_reduce_motion(true);
        });
        let renders = Rc::new(Cell::new(0));
        let ticker = cx.new(|_| Ticker(0));
        let (_, cx) = cx.add_window_view({
            let renders = renders.clone();
            move |window, cx| {
                let page = cx.new(|_| Page(renders));
                crate::Root::new(page, window, cx)
            }
        });
        let body = ticker.clone();
        open(cx, move |dialog, _, _| {
            dialog
                .child(body.clone())
                .footer(DialogFooter::new().child(Button::new("submit").primary().label("OK")))
        });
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

    /// Without a primary button that can be activated, a custom footer has no
    /// default action and its first control takes focus.
    #[gpui::test]
    fn a_footer_without_an_available_primary_action_focuses_its_first_control(
        cx: &mut TestAppContext,
    ) {
        let actions: [fn() -> Button; 3] = [
            || Button::new("submit").danger().label("Delete"),
            || Button::new("submit").primary().disabled(true).label("OK"),
            || Button::new("submit").primary().tab_stop(false).label("OK"),
        ];
        for action in actions {
            let cx = window(cx, size(px(1000.), px(800.)));
            let toggled = Rc::new(Cell::new(0usize));
            let toggle_cb = toggled.clone();
            let result = press_in_confirm_alert(cx, &["enter"], move |alert| {
                alert.footer(footer_with_checkbox(toggle_cb.clone(), action()))
            });
            assert_eq!((toggled.get(), result), (1, (0, 0)));
        }
    }

    /// A control in the body still comes before the action of a custom footer.
    #[gpui::test]
    fn a_control_in_the_body_takes_focus_before_a_custom_footer(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let clicked = Rc::new(Cell::new(0usize));
        let click_cb = clicked.clone();
        let result = press_in_confirm_alert(cx, &["enter"], move |alert| {
            let click_cb = click_cb.clone();
            alert
                .child(
                    Button::new("details")
                        .label("Details")
                        .on_click(move |_, _, _| click_cb.set(click_cb.get() + 1)),
                )
                .footer(footer_with_checkbox(
                    Rc::default(),
                    Button::new("submit").primary().label("OK"),
                ))
        });
        assert_eq!((clicked.get(), result), (1, (0, 0)));
    }

    /// The Enter that opened an alert, still held, must not confirm it through
    /// the focused action of a custom footer.
    #[gpui::test]
    fn holding_the_enter_that_opened_an_alert_does_not_run_its_footer_action(
        cx: &mut TestAppContext,
    ) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, move |alert, _, _| {
                let confirm_cb = confirm_cb.clone();
                alert
                    .title("Continue?")
                    .footer(footer_with_checkbox(
                        Rc::default(),
                        Button::new("submit").primary().label("OK"),
                    ))
                    .on_ok(move |_, _, _| {
                        confirm_cb.set(confirm_cb.get() + 1);
                        true
                    })
            })
        });
        cx.run_until_parked();
        frame(cx);
        frame(cx);
        let keystroke = Keystroke::parse("enter").unwrap();
        for _ in 0..2 {
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: true,
                prefer_character_input: false,
            });
        }
        cx.simulate_event(KeyUpEvent { keystroke });
        frame(cx);
        assert_eq!(confirmed.get(), 0, "the held Enter does not confirm");

        press_key(cx, "enter");
        assert_eq!(confirmed.get(), 1, "a fresh press confirms once");
    }

    /// The Enter that opened the alert, for example from a menu item, is
    /// released over the OK button and must not confirm.
    #[gpui::test]
    fn releasing_the_enter_that_opened_an_alert_does_not_confirm(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, move |alert, _, _| {
                let confirm_cb = confirm_cb.clone();
                alert.title("Continue?").confirm().on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    true
                })
            })
        });
        cx.run_until_parked();
        frame(cx);
        frame(cx);
        let keystroke = Keystroke::parse("enter").unwrap();
        cx.simulate_event(KeyUpEvent { keystroke });
        assert_eq!(confirmed.get(), 0);
    }

    /// The Enter that opened the alert, held until it repeats, must not confirm
    /// on release; a fresh press does, even when it is held too.
    #[gpui::test]
    fn holding_the_enter_that_opened_an_alert_does_not_confirm(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, move |alert, _, _| {
                let confirm_cb = confirm_cb.clone();
                alert.title("Continue?").confirm().on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    false
                })
            })
        });
        cx.run_until_parked();
        frame(cx);
        frame(cx);
        let keystroke = Keystroke::parse("enter").unwrap();
        let down = |is_held| KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held,
            prefer_character_input: false,
        };
        let up = || KeyUpEvent {
            keystroke: keystroke.clone(),
        };

        cx.simulate_event(down(true));
        cx.simulate_event(down(true));
        cx.simulate_event(up());
        assert_eq!(confirmed.get(), 0, "the held Enter does not confirm");

        cx.simulate_event(down(false));
        cx.simulate_event(down(true));
        cx.simulate_event(up());
        assert_eq!(confirmed.get(), 1, "a fresh press confirms once");
    }

    /// An Enter that arrives before the dialog's first frame settles focus must
    /// not confirm a dialog the user has not seen, whatever its OK variant.
    #[gpui::test]
    fn enter_before_the_first_frame_does_not_confirm(cx: &mut TestAppContext) {
        for (variant, expected) in [
            (ButtonVariant::Danger, (0, 1)),
            (ButtonVariant::Primary, (1, 0)),
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            let counts = Rc::new(Cell::new((0usize, 0usize)));
            let (ok, cancel) = (counts.clone(), counts.clone());
            cx.update(|window, cx| {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let (ok, cancel) = (ok.clone(), cancel.clone());
                    alert
                        .title("Continue?")
                        .confirm()
                        .ok_variant(variant)
                        .on_ok(move |_, _, _| {
                            ok.set((ok.get().0 + 1, ok.get().1));
                            true
                        })
                        .on_cancel(move |_, _, _| {
                            cancel.set((cancel.get().0, cancel.get().1 + 1));
                            true
                        })
                });
                window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
            });
            assert_eq!(counts.get(), (0, 0), "{variant:?} before the first frame");
            assert!(cx.update(|window, cx| window.has_active_dialog(cx)));

            frame(cx);
            frame(cx);
            press_key(cx, "enter");
            assert_eq!(counts.get(), expected, "{variant:?} once drawn");
        }
    }

    /// Changing the OK variant while the alert is open keeps the focused
    /// button focused, so Enter still runs that button.
    #[gpui::test]
    fn changing_the_ok_variant_keeps_the_focused_button(cx: &mut TestAppContext) {
        for (from, to, expected) in [
            (ButtonVariant::Danger, ButtonVariant::Primary, (0, 1)),
            (ButtonVariant::Primary, ButtonVariant::Danger, (1, 0)),
        ] {
            let cx = window(cx, size(px(1000.), px(800.)));
            let variant = Rc::new(Cell::new(from));
            let current = variant.clone();
            let counts = Rc::new(Cell::new((0usize, 0usize)));
            let result = counts.clone();
            cx.update(|window, cx| {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let (ok, cancel) = (counts.clone(), counts.clone());
                    alert
                        .title("Continue?")
                        .confirm()
                        .ok_variant(current.get())
                        .on_ok(move |_, _, _| {
                            ok.set((ok.get().0 + 1, ok.get().1));
                            true
                        })
                        .on_cancel(move |_, _, _| {
                            cancel.set((cancel.get().0, cancel.get().1 + 1));
                            true
                        })
                })
            });
            cx.run_until_parked();
            frame(cx);
            frame(cx);
            variant.set(to);
            cx.update(|window, _| window.refresh());
            frame(cx);
            frame(cx);
            press_key(cx, "enter");
            assert_eq!(result.get(), expected, "{from:?} to {to:?}");
        }
    }

    /// Only a control that acts on Enter keeps it: a focused element with no
    /// click handler or Enter binding leaves the key to the dialog's confirm.
    #[gpui::test]
    fn enter_on_a_focused_element_that_ignores_it_confirms(cx: &mut TestAppContext) {
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        let focus = cx.update(|_, cx| cx.focus_handle());
        let tracked = focus.clone();
        open(cx, move |dialog, _, _| {
            let confirm_cb = confirm_cb.clone();
            dialog
                .title("Confirm")
                .on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    true
                })
                .child(div().id("plain").track_focus(&tracked).child("Focusable"))
        });
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        press_key(cx, "enter");
        assert_eq!(confirmed.get(), 1, "enter confirms the dialog");
    }

    /// A popover keeps Enter inside its content: a focused element there that
    /// ignores the key must not confirm the dialog around the popover.
    #[gpui::test]
    fn enter_inside_a_popover_in_a_dialog_does_not_confirm(cx: &mut TestAppContext) {
        use crate::popover::Popover;
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        let focus = cx.update(|_, cx| cx.focus_handle());
        let tracked = focus.clone();
        open(cx, move |dialog, _, _| {
            let confirm_cb = confirm_cb.clone();
            dialog
                .title("Confirm")
                .on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    true
                })
                .child(
                    Popover::new("popover")
                        .default_open(true)
                        .trigger(Button::new("popover-trigger").label("More"))
                        .child(
                            div()
                                .id("in-popover")
                                .debug_selector(|| "in-popover".into())
                                .track_focus(&tracked)
                                .child("Item"),
                        ),
                )
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.update(|window, _| focus.is_focused(window)));

        press_key(cx, "enter");
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(confirmed.get(), 0, "enter does not confirm the dialog");
        assert!(
            cx.debug_bounds("in-popover").is_some(),
            "enter does not close the popover"
        );
    }

    /// A focused element inside the content with its own Enter binding keeps
    /// the key.
    #[gpui::test]
    fn enter_bound_by_a_focused_element_does_not_confirm(cx: &mut TestAppContext) {
        gpui::actions!(dialog_test, [Submit]);
        let cx = window(cx, size(px(1000.), px(800.)));
        cx.update(|_, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                "enter",
                Submit,
                Some("DialogTestField"),
            )])
        });
        let confirmed = Rc::new(Cell::new(0usize));
        let submitted = Rc::new(Cell::new(0usize));
        let confirm_cb = confirmed.clone();
        let submit_cb = submitted.clone();
        let focus = cx.update(|_, cx| cx.focus_handle());
        let tracked = focus.clone();
        open(cx, move |dialog, _, _| {
            let confirm_cb = confirm_cb.clone();
            let submit_cb = submit_cb.clone();
            dialog
                .title("Confirm")
                .on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    true
                })
                .child(
                    div()
                        .id("field")
                        .key_context("DialogTestField")
                        .track_focus(&tracked)
                        .on_action(move |_: &Submit, _, _| submit_cb.set(submit_cb.get() + 1))
                        .child("Field"),
                )
        });
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        press_key(cx, "enter");
        assert_eq!(submitted.get(), 1, "the element's own binding runs");
        assert_eq!(confirmed.get(), 0, "enter does not confirm the dialog");
    }

    /// A focusable element built on a bare `on_click`, such as a rating star,
    /// keeps the Enter that activates it.
    #[gpui::test]
    fn enter_on_a_focused_clickable_element_does_not_confirm(cx: &mut TestAppContext) {
        use crate::rating::Rating;
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let picks = Rc::new(std::cell::RefCell::new(Vec::new()));
        let confirm_cb = confirmed.clone();
        let pick_cb = picks.clone();
        open(cx, move |dialog, _, _| {
            let confirm_cb = confirm_cb.clone();
            let pick_cb = pick_cb.clone();
            dialog
                .close_button(false)
                .title("Rate")
                .on_ok(move |_, _, _| {
                    confirm_cb.set(confirm_cb.get() + 1);
                    true
                })
                .child(
                    Rating::new("rating")
                        .max(3)
                        .on_click(move |value, _, _| pick_cb.borrow_mut().push(*value)),
                )
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Opening focuses the first control, the first star.
        press_key(cx, "enter");
        assert_eq!(&*picks.borrow(), &[1], "enter selects the focused star");
        assert_eq!(confirmed.get(), 0, "enter does not confirm the dialog");
    }

    fn open_with_child(
        cx: &mut VisualTestContext,
        confirmed: Rc<Cell<usize>>,
        child: impl Fn() -> gpui::AnyElement + 'static,
    ) {
        open(cx, move |dialog, _, _| {
            let confirmed = confirmed.clone();
            dialog
                .title("Rename")
                .on_ok(move |_, _, _| {
                    confirmed.set(confirmed.get() + 1);
                    true
                })
                .child(child())
        });
    }

    /// A single-line Input submits on Enter; the dialog confirms.
    #[gpui::test]
    fn enter_in_a_single_line_input_confirms_the_dialog(cx: &mut TestAppContext) {
        use crate::input::{Input, InputState};
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let state = cx.update(|window, cx| cx.new(|cx| InputState::new(window, cx)));
        let input = state.clone();
        open_with_child(cx, confirmed.clone(), move || {
            Input::new(&input).into_any_element()
        });
        cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("draft");
        cx.simulate_keystrokes("enter");
        assert_eq!(confirmed.get(), 1, "enter in the input confirms the dialog");
        assert_eq!(cx.update(|_, cx| state.read(cx).value()), "draft");
    }

    /// A Textarea with `submit_on_enter` submits on Enter; the dialog confirms.
    #[gpui::test]
    fn enter_in_a_submitting_textarea_confirms_the_dialog(cx: &mut TestAppContext) {
        use crate::input::{Textarea, TextareaState};
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let state = cx
            .update(|window, cx| cx.new(|cx| TextareaState::new(window, cx).submit_on_enter(true)));
        let input = state.clone();
        open_with_child(cx, confirmed.clone(), move || {
            Textarea::new(&input).into_any_element()
        });
        cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("draft");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            confirmed.get(),
            1,
            "enter in the textarea confirms the dialog"
        );
        assert_eq!(cx.update(|_, cx| state.read(cx).value()), "draft");
    }

    /// A plain Textarea inserts a newline on Enter and keeps the dialog open.
    #[gpui::test]
    fn enter_in_a_textarea_inserts_a_newline_without_confirming(cx: &mut TestAppContext) {
        use crate::input::{Textarea, TextareaState};
        let cx = window(cx, size(px(1000.), px(800.)));
        let confirmed = Rc::new(Cell::new(0usize));
        let state = cx.update(|window, cx| cx.new(|cx| TextareaState::new(window, cx)));
        let input = state.clone();
        open_with_child(cx, confirmed.clone(), move || {
            Textarea::new(&input).into_any_element()
        });
        cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("draft");
        cx.simulate_keystrokes("enter");
        assert_eq!(confirmed.get(), 0, "enter does not confirm the dialog");
        assert_eq!(cx.update(|_, cx| state.read(cx).value()), "draft\n");
    }
}
