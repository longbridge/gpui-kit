use gpui_kit::{
    App, AppContext, Context, Entity, Focusable, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, px,
};

use gpui_kit::component::{
    Sizable as _, WindowExt,
    button::Button,
    clipboard::Clipboard,
    h_flex,
    input::{Input, InputState},
    v_flex,
};

use crate::section;

pub struct ClipboardStory {
    focus_handle: gpui_kit::FocusHandle,
    url_state: Entity<InputState>,
    masked: bool,
}

impl super::Story for ClipboardStory {
    fn title() -> &'static str {
        "Clipboard"
    }

    fn description() -> &'static str {
        "Copy text or generated values to the clipboard."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl ClipboardStory {
    pub(crate) fn new(window: &mut Window, cx: &mut App) -> Self {
        let url_state =
            cx.new(|cx| InputState::new(window, cx).default_value("https://github.com"));

        Self {
            url_state,
            focus_handle: cx.focus_handle(),
            masked: false,
        }
    }

    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }
}
impl Focusable for ClipboardStory {
    fn focus_handle(&self, _: &gpui_kit::App) -> gpui_kit::FocusHandle {
        self.focus_handle.clone()
    }
}
impl Render for ClipboardStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .justify_start()
            .gap_3()
            .child(
                section("Default")
                    .description("Copies a value supplied by the application.")
                    .w(px(480.))
                    .child(
                        h_flex().child(
                            Clipboard::new("clipboard1")
                                .label("Copy value")
                                .value_fn({
                                    let view = cx.entity();
                                    move |_, cx| {
                                        SharedString::from(format!(
                                            "masked :{}",
                                            view.read(cx).masked
                                        ))
                                    }
                                })
                                .on_copied(|value, window, cx| {
                                    window.push_notification(format!("Copied value: {}", value), cx)
                                }),
                        ),
                    ),
            )
            .child(
                section("Outline")
                    .description("Matches an outlined button beside it.")
                    .w(px(480.))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Clipboard::new("clipboard-outline")
                                    .label("Copy link")
                                    .outline()
                                    .small()
                                    .value("https://github.com"),
                            )
                            .child(
                                Button::new("open-link")
                                    .label("Open link")
                                    .outline()
                                    .small(),
                            ),
                    ),
            )
            .child(
                section("With Input")
                    .description("Copies the field's current value.")
                    .w(px(480.))
                    .child(
                        Input::new(&self.url_state).suffix(
                            Clipboard::new("clipboard2")
                                .value_fn({
                                    let state = self.url_state.clone();
                                    move |_, cx| state.read(cx).value()
                                })
                                .on_copied(|value, window, cx| {
                                    window.push_notification(format!("Copied value: {}", value), cx)
                                }),
                        ),
                    ),
            )
    }
}
