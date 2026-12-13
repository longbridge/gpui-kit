use gpui_base::LogicalStyledExt as _;
use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, Empty, Hsla, InteractiveElement, IntoElement, ParentElement as _,
    RenderOnce, Role, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window,
    div, prelude::FluentBuilder as _, px, rems, transparent_white,
};

use crate::{
    ActiveTheme as _, Colorize, Icon, IconName, Sizable, Size, StyledExt,
    button::{Button, ButtonVariants as _},
    h_flex,
    text::{Text, TextViewStyle},
};

/// The variant of the [`Alert`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AlertVariant {
    #[default]
    Default,
    Info,
    Success,
    Warning,
    Error,
}

impl AlertVariant {
    fn fg(&self, cx: &App) -> Hsla {
        match self {
            Self::Default => cx.theme().foreground,
            Self::Info => cx.theme().info,
            Self::Success => cx.theme().success,
            Self::Warning => cx.theme().warning,
            Self::Error => cx.theme().danger,
        }
    }

    fn bg(&self, cx: &App) -> Hsla {
        match self {
            Self::Default => cx.theme().background,
            Self::Info => cx.theme().info.mix_oklab(transparent_white(), 0.04),
            Self::Success => cx.theme().success.mix_oklab(transparent_white(), 0.04),
            Self::Warning => cx.theme().warning.mix_oklab(transparent_white(), 0.04),
            Self::Error => cx.theme().danger.mix_oklab(transparent_white(), 0.04),
        }
    }

    fn border_color(&self, cx: &App) -> Hsla {
        match self {
            Self::Default => cx.theme().border,
            Self::Info => cx.theme().info.mix_oklab(transparent_white(), 0.3),
            Self::Success => cx.theme().success.mix_oklab(transparent_white(), 0.3),
            Self::Warning => cx.theme().warning.mix_oklab(transparent_white(), 0.3),
            Self::Error => cx.theme().danger.mix_oklab(transparent_white(), 0.3),
        }
    }
}

/// Alert used to display a message to the user.
#[derive(IntoElement)]
pub struct Alert {
    id: ElementId,
    style: StyleRefinement,
    variant: AlertVariant,
    icon: Icon,
    title: Option<SharedString>,
    message: Text,
    size: Size,
    banner: bool,
    on_close: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
    visible: bool,
}

impl Alert {
    /// Create a new alert with the given message.
    pub fn new(id: impl Into<ElementId>, message: impl Into<Text>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            variant: AlertVariant::default(),
            icon: Icon::new(IconName::Info),
            title: None,
            message: message.into(),
            size: Size::default(),
            banner: false,
            visible: true,
            on_close: None,
        }
    }

    /// Create a new info [`AlertVariant::Info`] with the given message.
    pub fn info(id: impl Into<ElementId>, message: impl Into<Text>) -> Self {
        Self::new(id, message)
            .with_variant(AlertVariant::Info)
            .icon(IconName::Info)
    }

    /// Create a new [`AlertVariant::Success`] alert with the given message.
    pub fn success(id: impl Into<ElementId>, message: impl Into<Text>) -> Self {
        Self::new(id, message)
            .with_variant(AlertVariant::Success)
            .icon(IconName::CircleCheck)
    }

    /// Create a new [`AlertVariant::Warning`] alert with the given message.
    pub fn warning(id: impl Into<ElementId>, message: impl Into<Text>) -> Self {
        Self::new(id, message)
            .with_variant(AlertVariant::Warning)
            .icon(IconName::TriangleAlert)
    }

    /// Create a new [`AlertVariant::Error`] alert with the given message.
    pub fn error(id: impl Into<ElementId>, message: impl Into<Text>) -> Self {
        Self::new(id, message)
            .with_variant(AlertVariant::Error)
            .icon(IconName::CircleX)
    }

    /// Sets the [`AlertVariant`] of the alert.
    pub fn with_variant(mut self, variant: AlertVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Set the icon for the alert.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = icon.into();
        self
    }

    /// Set the title for the alert.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set alert as banner style.
    ///
    /// The `banner` style will make the alert take the full width of the container and not border and radius.
    /// This mode will not display `title`.
    pub fn banner(mut self) -> Self {
        self.banner = true;
        self
    }

    /// Set the visibility of the alert.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Set alert as closable, true will show Close icon.
    pub fn on_close(
        mut self,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(on_close));
        self
    }
}

impl Sizable for Alert {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for Alert {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Alert {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.visible {
            return Empty.into_any_element();
        }

        let (radius, padding_x, padding_y, gap) = match self.size {
            Size::XSmall => (cx.theme().radius, px(12.), px(6.), px(6.)),
            Size::Small => (cx.theme().radius, px(12.), px(8.), px(6.)),
            Size::Large => (cx.theme().radius_lg, px(20.), px(14.), px(12.)),
            _ => (cx.theme().radius, px(16.), px(10.), px(12.)),
        };

        let bg = self.variant.bg(cx);
        let fg = self.variant.fg(cx);
        let border_color = self.variant.border_color(cx);

        h_flex()
            .flex_row_dir(cx)
            .id(self.id)
            .role(Role::Alert)
            .w_full()
            .text_color(fg)
            .bg(bg)
            .px(padding_x)
            .py(padding_y)
            .gap(gap)
            .justify_between()
            .text_sm()
            .border_1()
            .border_color(border_color)
            .when(!self.banner, |this| this.rounded(radius).items_start())
            .refine_style(&self.style)
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_1()
                    .when(self.banner, |this| this.items_center())
                    .overflow_hidden()
                    .gap(gap)
                    .child(
                        div()
                            .when(!self.banner, |this| this.mt(px(5.)))
                            .child(self.icon),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .gap_3()
                            .when(!self.banner, |this| {
                                this.when_some(self.title, |this, title| {
                                    this.child(
                                        div()
                                            .id("title")
                                            .w_full()
                                            .truncate()
                                            .font_semibold()
                                            // Drawn as a bare string, which GPUI keeps
                                            // out of the accessibility tree.
                                            .when(!title.is_empty(), |this| {
                                                this.role(Role::Label).aria_value(title.clone())
                                            })
                                            .child(title),
                                    )
                                })
                            })
                            .child(match self.message {
                                // Drawn as a bare string, which GPUI keeps out of the
                                // accessibility tree; a rich text view carries its own.
                                Text::String(text) if !text.is_empty() => div()
                                    .id("message")
                                    .role(Role::Label)
                                    .aria_value(text.clone())
                                    .child(text)
                                    .into_any_element(),
                                message => message
                                    .style(TextViewStyle::default().paragraph_gap(rems(0.2)))
                                    .into_any_element(),
                            }),
                    ),
            )
            .when_some(self.on_close, |this, on_close| {
                this.child(
                    Button::new("close")
                        .icon(IconName::Close)
                        .accessibility_label("Close")
                        .ghost()
                        .xsmall()
                        .flex_shrink_0()
                        .on_click(move |ev, window, cx| {
                            on_close(ev, window, cx);
                        }),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{Context, Render, TestAppContext, div, px, size};

    use super::*;

    struct Harness {
        closed: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let closed = self.closed.clone();
            div().tab_group().size_full().child(
                Alert::info("alert", "Maintenance starts Friday at 22:00 UTC.")
                    .title("Scheduled maintenance")
                    .on_close(move |_, _, _| closed.set(closed.get() + 1)),
            )
        }
    }

    fn open(cx: &mut TestAppContext) -> (&mut gpui::VisualTestContext, Rc<Cell<usize>>) {
        cx.update(crate::init);
        let closed = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let closed = closed.clone();
            move |_, _| Harness { closed }
        });
        cx.simulate_resize(size(px(400.), px(200.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, closed)
    }

    /// The close control is an icon-only dismiss: it must be a named button a
    /// keyboard user can reach and activate, not a bare clickable glyph.
    #[gpui::test]
    fn the_close_control_is_a_named_keyboard_button(cx: &mut TestAppContext) {
        let (cx, closed) = open(cx);

        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility tree");
        let tree: serde_json::Value = serde_json::from_str(&json).expect("valid tree json");
        let close = tree["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .map(|node| &node["aria"])
            .find(|aria| aria["label"] == "Close")
            .expect("a close control named for assistive technology");
        assert_eq!(close["role"], "Button");

        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(
                window.focused(cx).is_some(),
                "the close control must be a keyboard focus stop"
            );
            window.draw(cx).clear(cx);
        });
        for key in ["enter", "space"] {
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
        }
        assert_eq!(closed.get(), 2, "Enter and Space must close the alert");
    }
}
