use gpui_kit::component::{
    ActiveTheme as _, h_flex,
    input::{Input, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::*;

use crate::section;

pub struct RevealTabFocusStory {
    focus_handle: FocusHandle,
    fields: Vec<Entity<InputState>>,
}

impl super::Story for RevealTabFocusStory {
    fn title() -> &'static str {
        "Reveal Tab Focus"
    }

    fn description() -> &'static str {
        "Scroll areas keep the focused control in view during keyboard navigation."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl RevealTabFocusStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self {
            focus_handle: cx.focus_handle(),
            fields: (1..=14)
                .map(|ix| {
                    cx.new(|cx| InputState::new(window, cx).placeholder(format!("Value {ix}")))
                })
                .collect(),
        })
    }

    fn row(&self, ix: usize, cx: &App) -> impl IntoElement {
        let input = &self.fields[ix - 1];
        h_flex()
            .id(("field", input.entity_id()))
            .gap_2()
            .child(
                div()
                    .w_16()
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("Field {ix}")),
            )
            .child(div().flex_1().min_w_0().child(Input::new(input)))
    }
}

impl Focusable for RevealTabFocusStory {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RevealTabFocusStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        section("Nested scroll areas")
            .description(
                "Click Field 1, then press Tab or Shift+Tab. Fields 5–10 scroll inside the form.",
            )
            .child(
                v_flex()
                    .w_full()
                    .max_w_96()
                    .h_56()
                    .gap_3()
                    .p_3()
                    .pr_5()
                    .overflow_y_scrollbar()
                    .children((1..=4).map(|ix| self.row(ix, cx)))
                    .child(
                        v_flex()
                            .w_full()
                            .h(px(112.))
                            .flex_shrink_0()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded(cx.theme().radius)
                            .overflow_hidden()
                            .child(
                                v_flex()
                                    .size_full()
                                    .gap_3()
                                    .py_2()
                                    .pr_4()
                                    .overflow_y_scrollbar()
                                    .children((5..=10).map(|ix| self.row(ix, cx))),
                            ),
                    )
                    .children((11..=14).map(|ix| self.row(ix, cx))),
            )
    }
}
