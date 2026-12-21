use std::{rc::Rc, time::Duration};

use crate::{
    ActiveTheme, AxisExt, IconName, Sizable, Size, StyledExt,
    checkbox::{checkbox_check_icon, unchecked_border_color},
    styled::is_focus_visible,
    text::Text,
    tooltip::ComponentTooltip,
    v_flex,
};
use crate::{StyleSized as _, ThemeStyled as _};
use gpui::{
    AnyElement, App, Axis, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder, relative, rems,
};
use gpui_base::{LogicalStyledExt as _, Radio as BaseRadio, RadioGroup as BaseRadioGroup};

/// A Radio element.
///
/// This is not included the Radio group implementation, you can manage the group by yourself.
#[derive(IntoElement)]
pub struct Radio {
    base: BaseRadio,
    style: StyleRefinement,
    id: ElementId,
    label: Option<Text>,
    /// The announced name, when the visible label is not it.
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    children: Vec<AnyElement>,
    checked: bool,
    disabled: bool,
    tab_stop: bool,
    tab_index: isize,
    size: Size,
    on_click: Option<Rc<dyn Fn(&bool, &mut Window, &mut App) + 'static>>,
    tooltip: ComponentTooltip,
    focus_ring_enabled: bool,
}

impl Radio {
    /// Create a new Radio element with the given id.
    pub fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            base: BaseRadio::new(id.clone()),
            id,
            style: StyleRefinement::default(),
            label: None,
            accessibility_label: None,
            accessibility_id: None,
            children: Vec::new(),
            checked: false,
            disabled: false,
            tab_index: 0,
            tab_stop: true,
            size: Size::default(),
            on_click: None,
            tooltip: ComponentTooltip::default(),
            focus_ring_enabled: true,
        }
    }

    /// Set tooltip text for the radio.
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip.text = Some((tooltip.into(), None));
        self
    }

    /// Overrides how long the pointer must rest before the tooltip shows.
    ///
    /// Defaults to [`gpui_base::TooltipDefaults::show_delay`].
    pub fn tooltip_show_delay(mut self, delay: Duration) -> Self {
        self.tooltip.show_delay = Some(delay);
        self
    }

    /// Set the label of the Radio element.
    pub fn label(mut self, label: impl Into<Text>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set the name a screen reader announces, when the visible label is not
    /// it.
    ///
    /// A radio's name comes from its [`label`](Self::label) by default. Setting
    /// this replaces the announced name without changing what is displayed.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients.
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set the checked state of the Radio element, default is `false`.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Set the disabled state of the Radio element, default is `false`.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Set the tab index for the Radio element, default is `0`.
    pub fn tab_index(mut self, tab_index: isize) -> Self {
        self.tab_index = tab_index;
        self
    }

    /// Set the tab stop for the Radio element, default is `true`.
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    /// Alias for [`Self::on_change`]. The last callback registered with either name wins.
    pub fn on_click(self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }

    /// Handle a requested checked value from pointer or keyboard activation.
    ///
    /// This is a controlled value: the owner must write the requested value and
    /// call `cx.notify()` to render it. Disabled controls do not call the handler.
    /// This and [`Self::on_click`] share one callback; chaining them replaces
    /// the previous handler instead of calling both.
    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl Sizable for Radio {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl crate::FocusableExt for Radio {
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring_enabled = enabled;
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.focus_ring_enabled
    }
}

impl Styled for Radio {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl InteractiveElement for Radio {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Radio {}

impl ParentElement for Radio {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Radio {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        let has_content = self.label.is_some() || !self.children.is_empty();
        // The indicator and the label text come from different ladders: at
        // Medium a 1rem indicator sits beside 0.875rem text. Center the
        // indicator on the label's first 1.25em line from both sizes instead
        // of assuming the indicator is one em of text.
        let (indicator_rem, label_rem) = match self.size {
            Size::XSmall => (0.75, 0.75),
            Size::Small => (0.875, 0.875),
            Size::Medium => (1., 0.875),
            Size::Large => (1.125, 1.),
            // A custom size sets no text size, so keep its previous gap.
            Size::Size(_) => (1., 1.),
        };
        let indicator_size = rems(indicator_rem);
        let indicator_offset = rems(((label_rem * 1.25 - indicator_rem) * 0.5).max(0.));
        let focus_handle = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focus_visible = is_focus_visible(&focus_handle, window);
        let disabled = self.disabled;
        let accessibility_label = self
            .accessibility_label
            .clone()
            .or_else(|| self.label.as_ref().map(|label| label.get_text(cx)));

        let (border_color, bg) = if checked {
            (cx.theme().primary, cx.theme().primary)
        } else {
            (
                unchecked_border_color(cx.theme()),
                cx.theme().input.opacity(0.5),
            )
        };
        let (border_color, bg) = if disabled {
            (border_color.opacity(0.5), bg.opacity(0.5))
        } else {
            (border_color, bg)
        };

        self.base
            .id(self.id.clone())
            .checked(self.checked)
            .disabled(self.disabled)
            .track_focus(&focus_handle)
            .tab_stop(self.tab_stop)
            .tab_index(self.tab_index)
            .when_some(accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            .h_flex()
            // The indicator leads, on the start edge.
            .flex_row_dir(cx)
            .gap_x_2()
            .text_color(cx.theme().foreground)
            .items_start()
            .line_height(relative(1.))
            .rounded(cx.theme().radius * 0.5)
            .when(focus_visible && self.focus_ring_enabled, |this| {
                this.focus_ring_style(window, cx)
            })
            .map(|this| match self.size {
                Size::Size(_) => this,
                size => this.input_text_size(size),
            })
            .refine_style(&self.style)
            .child(
                div()
                    .relative()
                    .size(indicator_size)
                    // Center on the first 1.25em line, including when the label wraps.
                    .when(has_content, |this| this.mt(indicator_offset))
                    .flex_shrink_0()
                    .rounded_full_style(cx)
                    .border_1()
                    .border_color(border_color)
                    .map(|this| match self.checked {
                        false => this.bg(cx.theme().input_background()),
                        true if disabled => this.bg(bg),
                        true => this.bg(cx.theme().tokens.primary),
                    })
                    .child(checkbox_check_icon(
                        self.id,
                        self.size,
                        checked.then_some(IconName::Check),
                        disabled,
                        window,
                        cx,
                    )),
            )
            .when(!self.children.is_empty() || self.label.is_some(), |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .line_height(relative(1.25))
                        .gap_1()
                        .when_some(self.label, |this, label| {
                            this.child(
                                div()
                                    .size_full()
                                    .when(self.disabled, |this| {
                                        this.text_color(cx.theme().muted_foreground)
                                    })
                                    .child(label),
                            )
                        })
                        .children(self.children),
                )
            })
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .when_some(self.on_click.clone(), |this, on_click| {
                this.on_change(move |next, _, window, cx| {
                    window.prevent_default();
                    on_click(&next, window, cx);
                })
            })
            .map(|this| self.tooltip.apply(this))
    }
}

/// A Radio group element.
#[derive(IntoElement)]
pub struct RadioGroup {
    id: ElementId,
    style: StyleRefinement,
    radios: Vec<Radio>,
    layout: Axis,
    selected_index: Option<usize>,
    disabled: bool,
    on_click: Option<Rc<dyn Fn(&usize, &mut Window, &mut App) + 'static>>,
}

impl RadioGroup {
    /// Creates a radio group with vertical layout and no selected item.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default().flex_1(),
            on_click: None,
            layout: Axis::Vertical,
            selected_index: None,
            disabled: false,
            radios: vec![],
        }
    }

    /// Create a new Radio group with default Vertical layout.
    pub fn vertical(id: impl Into<ElementId>) -> Self {
        Self::new(id)
    }

    /// Create a new Radio group with Horizontal layout.
    pub fn horizontal(id: impl Into<ElementId>) -> Self {
        Self::new(id).layout(Axis::Horizontal)
    }

    /// Set the layout of the Radio group. Default is `Axis::Vertical`.
    pub fn layout(mut self, layout: Axis) -> Self {
        self.layout = layout;
        self
    }

    /// Alias for [`Self::on_change`]. The last callback registered with either name wins.
    pub fn on_click(self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }

    /// Handle a requested selected index from pointer or keyboard activation.
    ///
    /// This is a controlled value: the owner must write the requested value and
    /// call `cx.notify()` to render it. Disabled controls do not call the handler.
    /// This and [`Self::on_click`] share one callback; chaining them replaces
    /// the previous handler instead of calling both.
    pub fn on_change(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Set the selected index.
    pub fn selected_index(mut self, index: Option<usize>) -> Self {
        self.selected_index = index;
        self
    }

    /// Set the disabled state.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Add a child Radio element.
    pub fn child(mut self, child: impl Into<Radio>) -> Self {
        self.radios.push(child.into());
        self
    }

    /// Add multiple child Radio elements.
    pub fn children(mut self, children: impl IntoIterator<Item = impl Into<Radio>>) -> Self {
        self.radios.extend(children.into_iter().map(Into::into));
        self
    }
}

impl Styled for RadioGroup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl From<&'static str> for Radio {
    fn from(label: &'static str) -> Self {
        Self::new(label).label(label)
    }
}

impl From<SharedString> for Radio {
    fn from(label: SharedString) -> Self {
        Self::new(label.clone()).label(label)
    }
}

impl From<String> for Radio {
    fn from(label: String) -> Self {
        Self::new(SharedString::from(label.clone())).label(SharedString::from(label))
    }
}

impl RenderOnce for RadioGroup {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let on_click = self.on_click;
        let disabled = self.disabled;
        let selected_ix = self.selected_index;

        let group = BaseRadioGroup::new(self.id).axis(self.layout);
        let group = if self.layout.is_vertical() {
            group.flex().flex_col()
        } else {
            group.flex_row_dir(cx).items_center().flex_wrap()
        };

        let total = self.radios.len();
        group
            .gap_3()
            .refine_style(&self.style)
            .children(self.radios.into_iter().enumerate().map(|(ix, mut radio)| {
                let checked = selected_ix == Some(ix);

                radio.base = radio.base.set_position(ix + 1, total);
                let item_disabled = radio.disabled;
                radio
                    .disabled(disabled || item_disabled)
                    .checked(checked)
                    .when_some(on_click.clone(), |this, on_click| {
                        this.on_click(move |_, window, cx| on_click(&ix, window, cx))
                    })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_accessibility_label_replaces_the_visible_one() {
        let plain = Radio::new("automatic").label("Automatic");
        assert_eq!(plain.accessibility_label, None);
        assert!(matches!(
            &plain.label,
            Some(Text::String(label)) if label.as_ref() == "Automatic"
        ));

        let named = Radio::new("automatic")
            .label("Automatic")
            .accessibility_label("Choose automatic mode");
        assert_eq!(
            named.accessibility_label.as_deref(),
            Some("Choose automatic mode"),
            "an explicit name must win over the visible label"
        );
        assert!(
            matches!(
                &named.label,
                Some(Text::String(label)) if label.as_ref() == "Automatic"
            ),
            "and must not change what is drawn"
        );
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn radios_in_a_group_keep_their_ids(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render};

        struct Harness;

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                RadioGroup::vertical("delivery")
                    .selected_index(Some(1))
                    .child(Radio::new("standard").label("Standard"))
                    .child(Radio::new("express").label("Express"))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Harness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, _| {
            let find = |id: &'static str| {
                gpui_base::test_support::find(window, &[], &ElementId::from(id))
                    .expect("the radio keeps the id it was given")
            };
            assert_eq!(find("standard").checked(), Some(false));
            assert_eq!(find("express").checked(), Some(true));
        });
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_radio_row_is_no_taller_than_its_label_line(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render};

        struct Harness;

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                v_flex()
                    .child(
                        div()
                            .debug_selector(|| "line-xs".into())
                            .text_xs()
                            .line_height(relative(1.25))
                            .child("Choose one"),
                    )
                    .child(Radio::new("xs").label("Choose one").with_size(Size::XSmall))
                    .child(
                        div()
                            .debug_selector(|| "line-sm".into())
                            .text_sm()
                            .line_height(relative(1.25))
                            .child("Choose one"),
                    )
                    .child(Radio::new("sm").label("Choose one").with_size(Size::Small))
                    .child(
                        div()
                            .debug_selector(|| "line-md".into())
                            .text_sm()
                            .line_height(relative(1.25))
                            .child("Choose one"),
                    )
                    .child(Radio::new("md").label("Choose one"))
                    .child(
                        div()
                            .debug_selector(|| "line-lg".into())
                            .text_base()
                            .line_height(relative(1.25))
                            .child("Choose one"),
                    )
                    .child(Radio::new("lg").label("Choose one").with_size(Size::Large))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Harness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // The indicator centers on the first line of the label, so a one-line
        // row must be exactly that line tall.
        for (control, line) in [
            ("xs", "line-xs"),
            ("sm", "line-sm"),
            ("md", "line-md"),
            ("lg", "line-lg"),
        ] {
            let row = cx.update(|window, _| {
                gpui_base::test_support::find(window, &[], &ElementId::from(control))
                    .expect("the radio is observed")
                    .bounds()
            });
            let line = cx
                .debug_bounds(line)
                .expect("the reference line is laid out");
            assert_eq!(row.size.height, line.size.height, "{control} row height");
        }
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn a_horizontal_group_lays_out_its_radios_with_its_own_styles(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, px};

        struct Harness;

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                RadioGroup::horizontal("billing")
                    .w(px(300.))
                    .justify_between()
                    .child(Radio::new("monthly").label("Monthly"))
                    .child(Radio::new("yearly").label("Yearly"))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Harness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, _| {
            let last = gpui_base::test_support::find(window, &[], &ElementId::from("yearly"))
                .expect("the last radio renders");
            assert!(
                last.bounds().right() >= px(299.),
                "justify_between must spread the radios to the group end edge, got {:?}",
                last.bounds()
            );
        });
    }
}
