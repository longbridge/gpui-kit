use gpui::{
    AnyElement, App, Axis, Background, ClickEvent, InteractiveElement as _, IntoElement,
    ParentElement, Pixels, RenderOnce, Role, StatefulInteractiveElement as _, StyleRefinement,
    Styled, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_base::{A11yDisabledExt as _, LogicalStyledExt as _, TestSupportExt as _};

use crate::{
    ActiveTheme as _, AxisExt, Icon, Size, StyleSized, StyledExt as _, ThemeStyled as _,
    styled::{DISABLED_OPACITY, disabled_on_fill, is_focus_visible},
};

/// The trigger part of a stepper item.
#[derive(IntoElement)]
pub(super) struct StepperTrigger {
    step: usize,
    checked_step: usize,
    style: StyleRefinement,
    icon: Option<Icon>,
    icon_size: Pixels,
    children: Vec<AnyElement>,
    layout: Axis,
    disabled: bool,
    text_center: bool,
    size: Size,
    on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
}

impl StepperTrigger {
    pub(super) fn new() -> Self {
        Self {
            step: 0,
            checked_step: 0,
            icon: None,
            icon_size: px(24.),
            layout: Axis::Horizontal,
            disabled: false,
            size: Size::default(),
            children: Vec::new(),
            text_center: false,
            style: StyleRefinement::default(),
            on_click: Box::new(|_, _, _| {}),
        }
    }

    pub(super) fn step(mut self, ix: usize) -> Self {
        self.step = ix;
        self
    }

    pub(super) fn checked_step(mut self, checked_step: usize) -> Self {
        self.checked_step = checked_step;
        self
    }

    pub(super) fn layout(mut self, layout: Axis) -> Self {
        self.layout = layout;
        self
    }

    pub(super) fn icon(mut self, icon: Option<impl Into<Icon>>) -> Self {
        self.icon = icon.map(|i| i.into());
        self
    }

    pub(super) fn icon_size(mut self, size: Pixels) -> Self {
        self.icon_size = size;
        self
    }

    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(super) fn with_size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    pub(super) fn text_center(mut self, center: bool) -> Self {
        self.text_center = center;
        self
    }

    pub(super) fn on_click<F>(mut self, f: F) -> Self
    where
        F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    {
        self.on_click = Box::new(f);
        self
    }
}

impl Styled for StepperTrigger {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for StepperTrigger {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for StepperTrigger {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_checked = self.step <= self.checked_step;
        let disabled = self.disabled;
        let focus_handle = window
            .use_keyed_state(("trigger", self.step), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focus_visible = is_focus_visible(&focus_handle, window);
        let tokens = &cx.theme().tokens;
        let (bg, fg): (Background, _) = if is_checked {
            (tokens.primary.into(), cx.theme().primary_foreground)
        } else {
            (tokens.secondary.into(), cx.theme().secondary_foreground)
        };

        div()
            .id(("trigger", self.step))
            .test_support()
            .when(!disabled || focus_handle.is_focused(window), |this| {
                this.track_focus(&focus_handle.tab_index(0).tab_stop(!disabled))
            })
            .role(Role::Button)
            .when(self.layout.is_horizontal(), |this| this.v_flex().gap_1())
            .when(self.layout.is_vertical(), |this| {
                this.h_flex().flex_row_dir(cx).gap_2()
            })
            .items_start()
            .when(self.text_center, |this| this.items_center())
            .input_text_size(self.size.smaller())
            .when(disabled, |this| {
                this.text_color(window.text_style().color.opacity(DISABLED_OPACITY))
            })
            .refine_style(&self.style)
            .child(
                div()
                    .id("indicator")
                    .size(self.icon_size)
                    .overflow_hidden()
                    .flex()
                    .rounded_full_style(cx)
                    .items_center()
                    .justify_center()
                    .bg(bg)
                    .text_color(fg)
                    .when(disabled, |this| {
                        this.bg(bg.opacity(DISABLED_OPACITY))
                            .text_color(disabled_on_fill(fg, cx))
                    })
                    .when(!disabled && !is_checked, |this| {
                        this.hover(|this| this.bg(cx.theme().tokens.secondary_hover))
                            .active(|this| this.bg(cx.theme().tokens.secondary_active))
                    })
                    .when(self.size != Size::XSmall, |this| {
                        this.map(|this| {
                            this.child(if let Some(icon) = self.icon {
                                icon.into_any_element()
                            } else {
                                div().child(format!("{}", self.step + 1)).into_any_element()
                            })
                        })
                    }),
            )
            .children(self.children)
            .when(!self.disabled, |this| {
                this.on_key_down(crate::actions::claim_enter)
                    .on_click(move |event, window, cx| {
                        (self.on_click)(event, window, cx);
                    })
            })
            .when(focus_visible, |this| this.focus_ring_style(window, cx))
            .a11y_disabled(self.disabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Element as _;

    struct Probe {
        nodes: std::rc::Rc<std::cell::RefCell<Vec<(bool, gpui::accesskit::Node)>>>,
    }

    impl gpui::Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let nodes = self.nodes.clone();
            gpui::canvas(
                move |_, window, cx| {
                    let mut nodes = nodes.borrow_mut();
                    nodes.clear();
                    for disabled in [false, true] {
                        let element = StepperTrigger::new()
                            .step(0)
                            .disabled(disabled)
                            .on_click(|_, _, _| {})
                            .render(window, cx)
                            .into_element();
                        let role = element.a11y_role();
                        let mut node =
                            gpui::accesskit::Node::new(role.unwrap_or(gpui::Role::Unknown));
                        element.write_a11y_info(&mut node);
                        nodes.push((disabled, node));
                    }
                },
                |_, _, _, _| {},
            )
        }
    }

    #[gpui::test]
    fn a_step_trigger_is_a_button_that_reports_its_disabled_state(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let nodes = std::rc::Rc::default();
        let (_, cx) = cx.add_window_view({
            let nodes = std::rc::Rc::clone(&nodes);
            move |_, _| Probe { nodes }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let nodes = nodes.borrow();
        assert_eq!(nodes.len(), 2);
        for (disabled, node) in nodes.iter() {
            assert_eq!(node.role(), gpui::Role::Button);
            assert_eq!(node.is_disabled(), *disabled);
            assert_eq!(
                node.supports_action(gpui::accesskit::Action::Click),
                !*disabled
            );
        }
    }
}
