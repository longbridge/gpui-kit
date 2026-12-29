use gpui::{
    AnyElement, ClickEvent, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, div,
    prelude::FluentBuilder as _,
};

use crate::{ActiveTheme as _, StyledExt};
use gpui_base::A11yDisabledExt as _;

/// A Link element like a `<a>` tag in HTML.
#[derive(IntoElement)]
pub struct Link {
    id: ElementId,
    style: StyleRefinement,
    href: Option<SharedString>,
    disabled: bool,
    on_click: Option<Box<dyn Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static>>,
    children: Vec<AnyElement>,
}

impl Link {
    /// Create a new Link element.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            href: None,
            on_click: None,
            disabled: false,
            children: Vec::new(),
        }
    }

    /// Set the href of the link.
    pub fn href(mut self, href: impl Into<SharedString>) -> Self {
        self.href = Some(href.into());
        self
    }

    /// Set the click handler of the link.
    ///
    /// If this set, the handler will be called when the link is clicked.
    /// Otherwise, the link will only open the href if set.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    /// Set the disabled state, default false.
    ///
    /// A disabled link ignores pointer activation and is reported as disabled
    /// to assistive technology.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for Link {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Link {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
        self.children.extend(elements)
    }
}

impl RenderOnce for Link {
    fn render(self, _: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let href = self.href.clone();
        let on_click = self.on_click;
        let disabled = self.disabled;
        let link = cx.theme().link;
        // A missing state token resolves to the base link color. Preserve
        // the existing pointer feedback when a state color equals the base.
        let state_color = |color, fade| {
            if color == link {
                link.opacity(fade)
            } else {
                color
            }
        };

        div()
            .id(self.id)
            .text_color(cx.theme().link)
            .text_decoration_1()
            .text_decoration_color(cx.theme().link.opacity(0.5))
            .when(disabled, |this| this.opacity(0.5).cursor_not_allowed())
            .when(!disabled, |this| {
                this.hover(|this| {
                    this.text_color(state_color(cx.theme().link_hover, 0.8))
                        .text_decoration_1()
                        .text_decoration_color(cx.theme().link)
                })
                .active(|this| {
                    this.text_color(state_color(cx.theme().link_active, 0.6))
                        .text_decoration_1()
                        .text_decoration_color(cx.theme().link)
                })
                .cursor_pointer()
            })
            .refine_style(&self.style)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .when(!disabled, |this| {
                this.on_click(move |e, window, cx| {
                    if let Some(href) = &href {
                        cx.open_url(&href.clone());
                    }
                    if let Some(on_click) = &on_click {
                        on_click(e, window, cx);
                    }
                })
            })
            .children(self.children)
            .a11y_disabled(disabled)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{Context, Element as _, Modifiers, Render, TestAppContext, div, point, px};

    use super::*;

    struct LinkHarness {
        disabled: bool,
        clicks: Rc<Cell<usize>>,
    }

    impl Render for LinkHarness {
        fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            Link::new("legacy-link")
                .href("https://example.com")
                .disabled(self.disabled)
                .size(px(100.))
                .child(
                    div()
                        .debug_selector(|| "legacy-link-child".into())
                        .child("Visible link"),
                )
                .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
        }
    }

    #[gpui::test]
    fn link_text_uses_the_hover_and_active_theme_colors(cx: &mut TestAppContext) {
        assert_link_text_colors(
            cx,
            serde_json::json!({
                "link": "#123456",
                "link.hover": "#234567",
                "link.active": "#345678"
            }),
            [
                gpui::rgb(0x123456).into(),
                gpui::rgb(0x234567).into(),
                gpui::rgb(0x345678).into(),
            ],
        );
    }

    #[gpui::test]
    fn link_text_fades_when_state_colors_are_omitted(cx: &mut TestAppContext) {
        let link: gpui::Hsla = gpui::rgb(0x123456).into();
        assert_link_text_colors(
            cx,
            serde_json::json!({ "link": "#123456" }),
            [link, link.opacity(0.8), link.opacity(0.6)],
        );
    }

    #[gpui::test]
    fn link_text_fades_when_state_colors_equal_the_base(cx: &mut TestAppContext) {
        let link: gpui::Hsla = gpui::rgb(0x123456).into();
        assert_link_text_colors(
            cx,
            serde_json::json!({
                "link": "#123456",
                "link.hover": "#123456",
                "link.active": "#123456"
            }),
            [link, link.opacity(0.8), link.opacity(0.6)],
        );
    }

    #[gpui::test]
    fn link_text_uses_each_state_color_independently(cx: &mut TestAppContext) {
        let link: gpui::Hsla = gpui::rgb(0x123456).into();
        assert_link_text_colors(
            cx,
            serde_json::json!({ "link": "#123456", "link.hover": "#234567" }),
            [link, gpui::rgb(0x234567).into(), link.opacity(0.6)],
        );
    }

    fn assert_link_text_colors(
        cx: &mut TestAppContext,
        colors: serde_json::Value,
        [rest, hover, active]: [gpui::Hsla; 3],
    ) {
        struct Probe(Rc<Cell<Option<gpui::Hsla>>>);

        impl Render for Probe {
            fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
                let color = self.0.clone();
                Link::new("link").size(px(100.)).child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |_, _, window, _| color.set(Some(window.text_style().color)),
                    )
                    .size_full(),
                )
            }
        }

        cx.update(|cx| {
            crate::init(cx);
            let config = serde_json::from_value::<crate::ThemeConfig>(serde_json::json!({
                "name": "Link colors",
                "mode": "light",
                "colors": colors
            }))
            .unwrap();
            crate::Theme::global_mut(cx).apply_config(&Rc::new(config));
        });
        let color = Rc::new(Cell::new(None));
        let (_, cx) = cx.add_window_view({
            let color = color.clone();
            move |_, _| Probe(color)
        });
        let draw =
            |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        let inside = point(px(10.), px(10.));
        cx.simulate_mouse_move(point(px(150.), px(150.)), None, Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(rest));

        cx.simulate_mouse_move(inside, None, Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(hover));

        cx.simulate_mouse_down(inside, MouseButton::Left, Modifiers::default());
        draw(cx);
        assert_eq!(color.get(), Some(active));
    }

    #[gpui::test]
    fn legacy_link_prepaints_children(cx: &mut TestAppContext) {
        let (cx, _) = harness(cx, false);
        let bounds = cx
            .debug_bounds("legacy-link-child")
            .expect("legacy Link child must participate in layout and prepaint");

        assert!(bounds.size.width > px(0.));
        assert!(bounds.size.height > px(0.));
    }

    fn harness(
        cx: &mut TestAppContext,
        disabled: bool,
    ) -> (&mut gpui::VisualTestContext, Rc<Cell<usize>>) {
        cx.update(crate::init);
        let clicks = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let clicks = clicks.clone();
            move |_, _| LinkHarness { disabled, clicks }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, clicks)
    }

    #[gpui::test]
    fn legacy_link_preserves_pointer_open_and_callback(cx: &mut TestAppContext) {
        let (cx, clicks) = harness(cx, false);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());

        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com"));
        assert_eq!(clicks.get(), 1);
    }

    /// `disabled` is a public builder that has to disable the link: no href is
    /// opened and no click handler runs.
    #[gpui::test]
    fn legacy_link_ignores_activation_when_disabled(cx: &mut TestAppContext) {
        let (cx, clicks) = harness(cx, true);
        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());

        assert_eq!(cx.opened_url(), None);
        assert_eq!(clicks.get(), 0);
    }

    #[gpui::test]
    fn legacy_link_remains_pointer_only(cx: &mut TestAppContext) {
        let (cx, clicks) = harness(cx, false);
        cx.simulate_keystrokes("enter space");

        assert_eq!(cx.opened_url(), None);
        assert_eq!(clicks.get(), 0);
    }

    #[gpui::test]
    fn a_disabled_link_is_marked_disabled_for_assistive_technology(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            for disabled in [false, true] {
                let mut node = gpui::accesskit::Node::new(gpui::Role::Unknown);
                Link::new("link")
                    .disabled(disabled)
                    .render(window, cx)
                    .into_element()
                    .write_a11y_info(&mut node);
                assert_eq!(node.is_disabled(), disabled, "disabled {disabled}");
            }
        });
    }
}
