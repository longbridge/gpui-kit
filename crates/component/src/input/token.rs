use super::InlineTokenContext;
use crate::{ActiveTheme as _, Disableable, Icon, Selectable, StyledExt as _};
use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _,
};

/// The element an [`InlineToken`](super::InlineToken) renders as by default. Editing
/// and activation belong to the input.
///
/// [`InputToken::label`] draws the same token outside an input, for example in
/// an editor built on `editor_host`. There, focus, opening the reference, a
/// tooltip and the accessible name belong to the element that contains it.
#[derive(IntoElement)]
pub struct InputToken {
    label: SharedString,
    selected: bool,
    disabled: bool,
    icon: Option<Icon>,
    style: StyleRefinement,
}
impl InputToken {
    /// The token an input renders for `context`: its label, selected and
    /// disabled state, line height and the width of the row.
    pub fn new(context: &InlineTokenContext) -> Self {
        Self::label(context.token().label().clone())
            .selected(context.is_selected())
            .disabled(context.is_disabled())
            .h(context.line_height())
            .max_w(context.available_width())
    }
    /// A token that shows `label` outside an input, drawn as an input draws its
    /// tokens. It is one line of the surrounding text tall and as wide as its
    /// label; `max_w` cuts the label short.
    ///
    /// When rendering multiple tokens outside an input, wrap each occurrence in
    /// an element with a unique ID to give its retained state a separate scope.
    pub fn label(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            selected: false,
            disabled: false,
            icon: None,
            style: StyleRefinement::default(),
        }
    }
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }
}
impl Selectable for InputToken {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}
impl Disableable for InputToken {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}
impl Styled for InputToken {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl RenderOnce for InputToken {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id("input-token")
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .h(window.line_height())
            .rounded(cx.theme().radius)
            .border_1()
            .map(|this| {
                // The selection color is translucent as a fill; its opaque form
                // is the matching border.
                if self.selected {
                    this.bg(cx.theme().selection)
                        .border_color(cx.theme().selection.alpha(1.))
                } else {
                    this.bg(cx.theme().muted).border_color(cx.theme().border)
                }
            })
            .text_color(cx.theme().foreground)
            .when(self.disabled, |this| this.opacity(0.5))
            .when_some(self.icon, |this, icon| {
                this.child(icon.size_3().flex_shrink_0())
            })
            .child(div().min_w_0().text_ellipsis().child(self.label))
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::InputToken;
    use crate::{Disableable as _, IconName, Selectable as _};

    #[gpui::test]
    fn test_input_token_builder(_cx: &mut gpui::TestAppContext) {
        let token = InputToken::label("gpui-kit")
            .icon(IconName::File)
            .selected(true)
            .disabled(true);
        assert_eq!(token.label.as_ref(), "gpui-kit");
        assert!(token.is_selected());
        assert!(token.disabled);
        assert!(token.icon.is_some());
    }

    #[cfg(feature = "test-support")]
    mod rendering {
        use super::*;
        use crate::input::{InlineToken, Input, InputState};
        use gpui::{
            AppContext as _, Bounds, Context, ElementId, Entity, InteractiveElement as _,
            IntoElement, ParentElement as _, Pixels, Render, Size, Styled as _, TestAppContext,
            VisualTestContext, Window, div, prelude::FluentBuilder as _, px,
        };
        use gpui_base::{TestSupportExt as _, test_support::find};

        /// Tokens drawn by themselves, outside any input.
        struct Standalone;
        impl Render for Standalone {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_size(px(14.))
                    .line_height(px(24.))
                    .child(
                        div()
                            .id("line")
                            .test_support()
                            .child(InputToken::label("Line")),
                    )
                    .child(
                        div()
                            .id("styled")
                            .test_support()
                            .child(InputToken::label("Styled").h(px(20.))),
                    )
                    .child(
                        div().id("narrow").test_support().child(
                            InputToken::label("A long reference that is cut short")
                                .selected(true)
                                .max_w(px(60.)),
                        ),
                    )
            }
        }

        fn size(cx: &mut VisualTestContext, id: &'static str) -> Size<Pixels> {
            let id = ElementId::from(id);
            cx.update(|window, _| {
                find(window, &[], &id)
                    .unwrap_or_else(|| panic!("missing {id:?}"))
                    .bounds()
                    .size
            })
        }

        #[gpui::test]
        fn label_renders_outside_an_input(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let (_, cx) = cx.add_window_view(|_, _| Standalone);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            // One line of the surrounding text, unless the caller sets a height.
            assert_eq!(size(cx, "line").height, px(24.));
            assert_eq!(size(cx, "styled").height, px(20.));
            // `max_w` cuts the label short instead of widening the row.
            assert_eq!(size(cx, "narrow").width, px(60.));
        }

        /// An input whose tokens render by default, or through
        /// [`InputToken::label`] given the state the input reports.
        struct Host {
            state: Entity<InputState>,
            label: bool,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Input::new(&self.state)
                    .w(px(160.))
                    .when(self.label, |input| {
                        input.token(|token, _, _| {
                            InputToken::label(token.token().label().clone())
                                .selected(token.is_selected())
                                .disabled(token.is_disabled())
                                .h(token.line_height())
                                .max_w(token.available_width())
                        })
                    })
            }
        }

        /// The bounds of a short token and of one wider than the input.
        fn token_bounds(cx: &mut TestAppContext, label: bool) -> [Bounds<Pixels>; 2] {
            const LONG: &str = "a reference far wider than the input that holds it";
            let text = format!("see @a and {LONG}");
            let (short, long) = (4..6, text.len() - LONG.len()..text.len());
            let state = std::rc::Rc::new(std::cell::RefCell::new(None));
            let window = cx.add_window({
                let state = state.clone();
                move |window, cx| {
                    let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
                    *state.borrow_mut() = Some(input.clone());
                    let host = cx.new(|_| Host {
                        state: input,
                        label,
                    });
                    crate::Root::new(host, window, cx)
                }
            });
            let state = state.borrow().clone().unwrap();
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    let a = InlineToken::new("a", "@a");
                    state
                        .replace_range_with_token(short.clone(), a, window, cx)
                        .unwrap();
                    let b = InlineToken::new("b", LONG);
                    state
                        .replace_range_with_token(long.clone(), b, window, cx)
                        .unwrap();
                });
                window.draw(cx).clear(cx);
                let state = state.read(cx);
                [short, long].map(|range| state.range_to_bounds(&range).unwrap())
            })
        }

        #[gpui::test]
        fn label_renders_like_the_default_token_of_an_input(cx: &mut TestAppContext) {
            cx.update(crate::init);
            let default = token_bounds(cx, false);
            assert_eq!(default, token_bounds(cx, true));
            // A label wider than the row is cut to the available width.
            assert!(default[1].size.width < px(160.), "{default:?}");
        }
    }
}
