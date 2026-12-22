use std::rc::Rc;

use gpui::{
    App, ClickEvent, Entity, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

use crate::{
    ActiveTheme as _, Disableable, Sizable, Size, StyledExt as _,
    button::Button,
    input::{Input, InputState},
};

type BrowseHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A path input paired with a browse button.
///
/// The text and its placeholder live in the supplied [`InputState`]; the
/// application provides the browse action, usually opening a directory or file
/// picker. The component only owns the layout, error text and disabled state;
/// it does not access the filesystem.
#[derive(IntoElement)]
pub struct PathInput {
    style: StyleRefinement,
    input: Entity<InputState>,
    size: Size,
    disabled: bool,
    cleanable: bool,
    browse_label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    error: Option<SharedString>,
    on_browse: Option<BrowseHandler>,
}

impl PathInput {
    /// Create a path input bound to the text state.
    pub fn new(input: &Entity<InputState>) -> Self {
        Self {
            style: StyleRefinement::default(),
            input: input.clone(),
            size: Size::Medium,
            disabled: false,
            cleanable: true,
            browse_label: None,
            accessibility_label: None,
            accessibility_id: None,
            error: None,
            on_browse: None,
        }
    }

    /// Replace the visually hidden browse button label.
    pub fn browse_label(mut self, label: impl Into<SharedString>) -> Self {
        self.browse_label = Some(label.into());
        self
    }

    /// Handle a click on the browse button.
    ///
    /// Without a handler the button is shown disabled so the layout does not
    /// jump when an application temporarily has no picker service.
    pub fn on_browse(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_browse = Some(Rc::new(handler));
        self
    }

    /// Set the name a screen reader announces for the text field.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients.
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Show a validation message below the field.
    pub fn error(mut self, error: impl Into<SharedString>) -> Self {
        self.error = Some(error.into());
        self
    }

    /// Set whether the field shows its clear button, default is true.
    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.cleanable = cleanable;
        self
    }
}

impl Disableable for PathInput {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Sizable for PathInput {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for PathInput {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for PathInput {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let error = self.error;
        let disabled = self.disabled;
        let has_error = error.is_some();
        let browse_label = self
            .browse_label
            .unwrap_or_else(|| t!("PathInput.Browse").to_string().into());
        let browse_action = self.on_browse.clone();
        let input = Input::new(&self.input)
            .with_size(self.size)
            .disabled(self.disabled)
            .cleanable(self.cleanable)
            .flex_1()
            .min_w_0()
            .when(has_error, |this| this.border_color(cx.theme().danger))
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id));

        let mut browse = Button::new(("path-input-browse", self.input.entity_id()))
            .outline()
            .with_size(self.size)
            .accessibility_label(browse_label.clone())
            .disabled(disabled || browse_action.is_none())
            .child(browse_label);
        if let Some(handler) = browse_action
            && !disabled
        {
            browse = browse.on_click(move |event, window, cx| handler(event, window, cx));
        }

        div()
            .id(("path-input", self.input.entity_id()))
            .flex()
            .flex_col()
            .gap(px(4.))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .w_full()
                    .child(input)
                    .child(
                        div()
                            .debug_selector(|| "path-input-browse".into())
                            .child(browse),
                    ),
            )
            .when_some(error, |this, error| {
                this.child(
                    div()
                        .debug_selector(|| "path-input-error".into())
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, IntoElement, Modifiers, Render, TestAppContext,
        VisualTestContext, div,
    };

    use super::*;

    struct Harness {
        input: Entity<InputState>,
        clicks: Rc<Cell<usize>>,
        disabled: bool,
        error: Option<&'static str>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            div().size(px(420.)).p_2().child(
                PathInput::new(&self.input)
                    .accessibility_label("Project path")
                    .disabled(self.disabled)
                    .when_some(self.error, |this, error| this.error(error))
                    .on_browse(move |_, _, _| clicks.set(clicks.get() + 1)),
            )
        }
    }

    fn harness<'a>(
        cx: &'a mut TestAppContext,
        disabled: bool,
        error: Option<&'static str>,
    ) -> (
        &'a mut VisualTestContext,
        Entity<InputState>,
        Rc<Cell<usize>>,
    ) {
        cx.update(crate::init);
        let clicks = Rc::new(Cell::new(0));
        let input_slot: Rc<RefCell<Option<Entity<InputState>>>> = Rc::default();
        let clicks_for_window = clicks.clone();
        let input_slot_for_window = input_slot.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Path"));
            input_slot_for_window.borrow_mut().replace(input.clone());
            Harness {
                input,
                clicks: clicks_for_window,
                disabled,
                error,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let input = input_slot.borrow().clone().expect("input");
        (cx, input, clicks)
    }

    #[gpui::test]
    fn browse_button_calls_the_handler_and_respects_disabled(cx: &mut TestAppContext) {
        let (cx, _input, clicks) = harness(cx, false, None);
        let bounds = cx.debug_bounds("path-input-browse").expect("browse button");
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert_eq!(clicks.get(), 1);

        let (cx, _input, clicks) = harness(cx, true, None);
        let bounds = cx.debug_bounds("path-input-browse").expect("browse button");
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert_eq!(clicks.get(), 0);
    }

    #[gpui::test]
    fn error_message_is_rendered_below_the_field(cx: &mut TestAppContext) {
        let (cx, _input, _clicks) = harness(cx, false, Some("Path does not exist"));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert!(cx.debug_bounds("path-input-error").is_some());

        let (cx, _input, _clicks) = harness(cx, false, None);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert!(cx.debug_bounds("path-input-error").is_none());
    }
}
