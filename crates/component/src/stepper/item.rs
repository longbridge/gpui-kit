use gpui::{
    AnyElement, App, Axis, ClickEvent, Half, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, RenderOnce, Role, StatefulInteractiveElement as _, StyleRefinement, Styled, Window,
    div, prelude::FluentBuilder as _, px, relative,
};
use gpui_base::{A11yDisabledExt as _, LogicalStyledExt as _, TestSupportExt as _};

use crate::{
    ActiveTheme as _, AxisExt, Icon, Sizable, Size, StyledExt as _,
    stepper::trigger::StepperTrigger, styled::DISABLED_OPACITY,
};

/// A step item within a [`Stepper`].
#[derive(IntoElement)]
pub struct StepperItem {
    step: usize,
    checked_step: usize,
    total_items: usize,
    style: StyleRefinement,
    icon: Option<Icon>,
    children: Vec<AnyElement>,
    layout: Axis,
    disabled: bool,
    size: Size,
    is_last: bool,
    text_center: bool,
    on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
}

impl StepperItem {
    pub fn new() -> Self {
        Self {
            step: 0,
            checked_step: 0,
            total_items: 0,
            style: StyleRefinement::default(),
            icon: None,
            layout: Axis::Horizontal,
            disabled: false,
            size: Size::default(),
            is_last: false,
            text_center: false,
            children: Vec::new(),
            on_click: Box::new(|_, _, _| {}),
        }
    }

    /// Set the icon of the stepper item.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Set disabled state of the stepper item.
    ///
    /// Will override the stepper's disabled state if set to true.
    ///
    /// Default is false.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(super) fn text_center(mut self, center: bool) -> Self {
        self.text_center = center;
        self
    }

    pub(super) fn step(mut self, ix: usize) -> Self {
        self.step = ix;
        self
    }

    pub(super) fn checked_step(mut self, checked_step: usize) -> Self {
        self.checked_step = checked_step;
        self
    }

    pub(super) fn total_items(mut self, total_items: usize) -> Self {
        self.total_items = total_items;
        self
    }

    pub(super) fn layout(mut self, layout: Axis) -> Self {
        self.layout = layout;
        self
    }

    pub(super) fn is_last(mut self, is_last: bool) -> Self {
        self.is_last = is_last;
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

impl ParentElement for StepperItem {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Sizable for StepperItem {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for StepperItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for StepperItem {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_passed = self.step < self.checked_step;
        let icon_size = match self.size {
            Size::XSmall => px(8.),
            Size::Small => px(18.),
            Size::Large => px(32.),
            _ => px(24.),
        };

        div()
            .id(("stepper-item", self.step))
            .test_support()
            .role(Role::ListItem)
            .aria_position_in_set(self.step)
            .when(self.total_items > 0, |this| {
                this.aria_size_of_set(self.total_items)
            })
            .relative()
            .when(self.layout.is_horizontal(), |this| {
                this.h_flex().flex_row_dir(cx)
            })
            .when(self.layout.is_vertical(), |this| this.v_flex())
            .when(!self.is_last, |this| this.flex_1())
            .when(self.text_center, |this| this.flex_1().justify_center())
            .items_start()
            .refine_style(&self.style)
            .child(
                StepperTrigger::new()
                    .icon(self.icon)
                    .icon_size(icon_size)
                    .step(self.step)
                    .with_size(self.size)
                    .checked_step(self.checked_step)
                    .text_center(self.text_center)
                    .layout(self.layout)
                    .disabled(self.disabled)
                    .children(self.children)
                    .on_click({
                        let on_click = self.on_click;
                        move |e, window, cx| {
                            on_click(e, window, cx);
                        }
                    }),
            )
            .when(!self.is_last, |this| {
                this.child(
                    StepperSeparator::new()
                        .with_size(self.size)
                        .layout(self.layout)
                        .text_center(self.text_center)
                        .icon_size(icon_size)
                        .checked(is_passed)
                        .disabled(self.disabled),
                )
            })
            .a11y_disabled(self.disabled)
    }
}

/// A separator between stepper items.
///
/// Default is `absolute` positioned.
#[derive(IntoElement)]
struct StepperSeparator {
    size: Size,
    checked: bool,
    disabled: bool,
    icon_size: Pixels,
    layout: Axis,
    style: StyleRefinement,
    text_center: bool,
}

impl StepperSeparator {
    fn new() -> Self {
        Self {
            size: Size::default(),
            checked: false,
            disabled: false,
            icon_size: px(24.),
            layout: Axis::Horizontal,
            style: StyleRefinement::default(),
            text_center: false,
        }
    }

    fn with_size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    fn text_center(mut self, center: bool) -> Self {
        self.text_center = center;
        self
    }

    fn layout(mut self, layout: Axis) -> Self {
        self.layout = layout;
        self
    }

    fn icon_size(mut self, size: Pixels) -> Self {
        self.icon_size = size;
        self
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for StepperSeparator {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for StepperSeparator {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let icon_size = self.icon_size;
        let text_center = self.text_center;
        let separator_wide = match self.size {
            Size::XSmall => px(1.5),
            Size::Large => px(3.),
            _ => px(2.),
        };

        let gap = px(4.);

        div()
            .absolute()
            .flex_1()
            .when(self.layout.is_horizontal(), |this| {
                this.h(separator_wide).mt(icon_size.half()).map(|this| {
                    if !text_center {
                        this.ms(icon_size + gap, cx).me(gap, cx).left_0().right_0()
                    } else {
                        this.mx(icon_size.half() + gap)
                            .inset_s(relative(0.5), cx)
                            .inset_e(relative(-0.5), cx)
                    }
                })
            })
            .when(self.layout.is_vertical(), |this| {
                this.w(separator_wide).ms(icon_size.half(), cx).map(|this| {
                    if !text_center {
                        this.mt(icon_size + gap).mb(gap).top_0().bottom_0()
                    } else {
                        this.mx(icon_size.half() + gap)
                            .top(relative(0.5))
                            .bottom(relative(-0.5))
                    }
                })
            })
            .refine_style(&self.style)
            .bg(cx.theme().border)
            .when(self.checked, |this| this.bg(cx.theme().tokens.primary))
            .when(self.disabled, |this| this.opacity(DISABLED_OPACITY))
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
                        let element = StepperItem::new()
                            .disabled(disabled)
                            .step(1)
                            .total_items(3)
                            .render(window, cx)
                            .into_element();
                        let mut node = gpui::accesskit::Node::new(
                            element.a11y_role().unwrap_or(Role::Unknown),
                        );
                        element.write_a11y_info(&mut node);
                        nodes.push((disabled, node));
                    }
                },
                |_, _, _, _| {},
            )
        }
    }

    #[gpui::test]
    fn a_disabled_stepper_item_marks_its_node_disabled(cx: &mut gpui::TestAppContext) {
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
            assert_eq!(node.is_disabled(), *disabled);
        }
    }

    #[gpui::test]
    fn a_stepper_item_reports_its_position_and_set_size(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let nodes = std::rc::Rc::default();
        let (_, cx) = cx.add_window_view({
            let nodes = std::rc::Rc::clone(&nodes);
            move |_, _| Probe { nodes }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let nodes = nodes.borrow();
        let (_, node) = &nodes[0];
        assert_eq!(node.role(), Role::ListItem);
        assert_eq!(node.position_in_set(), Some(1));
        assert_eq!(node.size_of_set(), Some(3));
    }
}
