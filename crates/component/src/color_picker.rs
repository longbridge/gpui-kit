use gpui::{
    Anchor, AnyElement, App, Context, ElementId, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement, RenderOnce, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, TextAlign, Window, div, hsla,
    linear_color_stop, linear_gradient, prelude::FluentBuilder as _,
};
use rust_i18n::t;

use gpui_base::{ColorPicker as BaseColorPicker, ColorSwatch};
pub use gpui_base::{ColorPickerEvent, ColorPickerState};

use crate::{
    ActiveTheme as _, Colorize as _, Icon, Selectable, Sizable, Size, StyleSized, StyledExt as _,
    ThemeStyled as _, h_flex,
    input::{Input, input_style},
    popover::Popover,
    select::Caret,
    separator::Separator,
    slider::Slider,
    tab::{Tab, TabBar},
    tooltip::{ManagedTooltipExt as _, Tooltip},
    v_flex,
};

fn color_palettes() -> Vec<Vec<Hsla>> {
    use crate::theme::DEFAULT_COLORS;
    use itertools::Itertools as _;

    macro_rules! c {
        ($color:tt) => {
            DEFAULT_COLORS
                .$color
                .keys()
                .sorted()
                .map(|k| DEFAULT_COLORS.$color.get(k).map(|c| c.hsla).unwrap())
                .collect::<Vec<_>>()
        };
    }

    vec![
        c!(stone),
        c!(red),
        c!(orange),
        c!(yellow),
        c!(green),
        c!(cyan),
        c!(blue),
        c!(purple),
        c!(pink),
    ]
}

/// A color picker element.
#[derive(IntoElement)]
pub struct ColorPicker {
    id: ElementId,
    style: StyleRefinement,
    state: Entity<ColorPickerState>,
    featured_colors: Option<Vec<Hsla>>,
    label: Option<SharedString>,
    /// The announced name, when the visible label is not it.
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    icon: Option<Icon>,
    size: Size,
    anchor: Anchor,
    /// Draws the trigger as a framed field, see [`ColorSelect`].
    field: bool,
    placeholder: Option<SharedString>,
}

impl ColorPicker {
    /// Create a new color picker element with the given [`ColorPickerState`].
    pub fn new(state: &Entity<ColorPickerState>) -> Self {
        Self {
            id: ("color-picker", state.entity_id()).into(),
            style: StyleRefinement::default(),
            state: state.clone(),
            featured_colors: None,
            size: Size::Medium,
            label: None,
            accessibility_label: None,
            accessibility_id: None,
            icon: None,
            anchor: Anchor::TopLeft,
            field: false,
            placeholder: None,
        }
    }

    /// Set the featured colors to be displayed in the color picker.
    ///
    /// This is used to display a set of colors that the user can quickly select from,
    /// for example provided user's last used colors.
    pub fn featured_colors(mut self, colors: Vec<Hsla>) -> Self {
        self.featured_colors = Some(colors);
        self
    }

    /// Set the icon to the color picker button.
    ///
    /// If this is set the color picker button will display the icon.
    /// Else it will display the square color of the current value.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Set the label to be displayed above the color picker.
    ///
    /// Default is `None`.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set the name a screen reader announces, when the visible label is not
    /// it.
    ///
    /// A color picker's name comes from its [`label`](Self::label) by default.
    /// Setting this replaces the announced name without changing the visible
    /// label.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set the anchor corner of the color picker.
    ///
    /// Default is `Anchor::TopLeft`.
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    fn render_item(&self, id: impl Into<ElementId>, color: Hsla, cx: &mut App) -> ColorSwatch {
        let selected = self.state.read(cx).value() == Some(color);
        let hover_state = self.state.clone();
        let click_state = self.state.clone();

        ColorSwatch::new(id, color)
            .selected(selected)
            .h_5()
            .w_5()
            .bg(color)
            .border_1()
            .border_color(color.darken(0.1))
            .hover(|this| this.border_color(color.darken(0.3)).bg(color.lighten(0.1)))
            .active(|this| this.border_color(color.darken(0.5)).bg(color.darken(0.2)))
            .on_hover(move |color, entered, window, cx| {
                if entered {
                    hover_state.update(cx, |state, cx| state.preview_color(color, window, cx));
                }
            })
            .on_click(move |color, _, window, cx| {
                click_state.update(cx, |state, cx| state.select_color(color, window, cx));
            })
    }

    fn render_colors(&self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.state
            .update(cx, |state, cx| state.sync_pending_value(window, cx));

        let active_tab = self.state.read(cx).active_tab();
        let (slider_color, hovered_color) = {
            let state = self.state.read(cx);
            let slider_color = state
                .displayed_color()
                .unwrap_or_else(|| hsla(0., 0., 0., 1.));
            (slider_color, state.preview())
        };
        let tab_state = self.state.clone();

        v_flex()
            .when(cfg!(test), |this| {
                this.debug_selector(|| "color-picker-panel".into())
            })
            .p_0p5()
            .gap_3()
            .child(
                TabBar::new("mode")
                    .segmented()
                    .selected_index(active_tab)
                    .on_click(move |ix: &usize, _, cx| {
                        tab_state.update(cx, |state, cx| state.set_active_tab(*ix, cx));
                    })
                    .child(Tab::new().flex_1().label(t!("ColorPicker.Palette")))
                    .child(Tab::new().flex_1().label(t!("ColorPicker.HSLA"))),
            )
            .child(match active_tab {
                0 => self.render_palette_panel(cx).into_any_element(),
                _ => self
                    .render_slider_tab_panel(slider_color, cx)
                    .into_any_element(),
            })
            .when_some(hovered_color, |this, hovered_color| {
                this.child(Separator::horizontal()).child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .bg(hovered_color)
                                .flex_shrink_0()
                                .border_1()
                                .border_color(hovered_color.darken(0.2))
                                .size_5()
                                .rounded(cx.theme().radius),
                        )
                        .child(Input::new(self.state.read(cx).hex_input()).small().px_2p5()),
                )
            })
    }

    fn render_palette_panel(&self, cx: &mut App) -> impl IntoElement {
        let featured_colors = self.featured_colors.clone().unwrap_or(vec![
            cx.theme().red,
            cx.theme().red_light,
            cx.theme().blue,
            cx.theme().blue_light,
            cx.theme().green,
            cx.theme().green_light,
            cx.theme().yellow,
            cx.theme().yellow_light,
            cx.theme().cyan,
            cx.theme().cyan_light,
            cx.theme().magenta,
            cx.theme().magenta_light,
        ]);

        v_flex()
            .gap_3()
            .child(
                h_flex().gap_1().flex_wrap().children(
                    featured_colors
                        .iter()
                        // Featured slots may contain the same color more than once.
                        .enumerate()
                        .map(|(ix, color)| {
                            let last = ix + 1 == featured_colors.len();
                            self.render_item(("featured-color", ix), *color, cx)
                                .when(cfg!(test) && ix == 0, |this| {
                                    this.debug_selector(|| "featured-swatch-first".into())
                                })
                                .when(cfg!(test) && last, |this| {
                                    this.debug_selector(|| "featured-swatch-last".into())
                                })
                        }),
                ),
            )
            .child(Separator::horizontal())
            .child(
                v_flex()
                    .gap_1()
                    .children(color_palettes().iter().enumerate().map(|(ix, sub_colors)| {
                        h_flex().id(("palette-row", ix)).gap_1().children(
                            sub_colors.iter().rev().map(|color| {
                                self.render_item(
                                    SharedString::from(format!("color-{}", color.to_hex())),
                                    *color,
                                    cx,
                                )
                            }),
                        )
                    })),
            )
    }

    fn render_slider_tab_panel(&self, slider_color: Hsla, cx: &mut App) -> impl IntoElement {
        let sliders = self.state.read(cx).sliders().clone();
        let steps = 96usize;
        let hue_colors = (0..steps)
            .map(|ix| {
                let h = ix as f32 / (steps.saturating_sub(1)) as f32;
                hsla(h, 1.0, 0.5, 1.0)
            })
            .collect::<Vec<_>>();
        let saturation_start = hsla(slider_color.h, 0.0, slider_color.l, 1.0);
        let saturation_end = hsla(slider_color.h, 1.0, slider_color.l, 1.0);
        let lightness_colors = (0..steps)
            .map(|ix| {
                let l = ix as f32 / (steps.saturating_sub(1)) as f32;
                hsla(slider_color.h, 1.0, l, 1.0)
            })
            .collect::<Vec<_>>();
        let alpha_start = hsla(slider_color.h, slider_color.s, slider_color.l, 0.0);
        let alpha_end = hsla(slider_color.h, slider_color.s, slider_color.l, 1.0);

        let label_color = cx.theme().foreground.opacity(0.7);

        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .min_w_16()
                            .text_xs()
                            .text_color(label_color)
                            .child(t!("ColorPicker.Hue")),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .flex_1()
                            .h_8()
                            .child(self.render_slider_track(hue_colors, cx))
                            .child(
                                Slider::new(sliders.hue())
                                    .accessibility_label(t!("ColorPicker.Hue"))
                                    .flex_1()
                                    .bg(cx.theme().transparent),
                            ),
                    )
                    .child(
                        div()
                            .w_10()
                            .text_xs()
                            .text_color(label_color)
                            .text_align(TextAlign::Right)
                            .child(format!("{:.0}", slider_color.h * 360.)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .min_w_16()
                            .text_xs()
                            .text_color(label_color)
                            .child(t!("ColorPicker.Saturation")),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .flex_1()
                            .h_8()
                            .child(self.render_slider_track_gradient(
                                saturation_start,
                                saturation_end,
                                cx,
                            ))
                            .child(
                                Slider::new(sliders.saturation())
                                    .accessibility_label(t!("ColorPicker.Saturation"))
                                    .flex_1()
                                    .bg(cx.theme().transparent),
                            ),
                    )
                    .child(
                        div()
                            .w_10()
                            .text_xs()
                            .text_color(label_color)
                            .text_align(TextAlign::Right)
                            .child(format!("{:.0}", slider_color.s * 100.)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .min_w_16()
                            .text_xs()
                            .text_color(label_color)
                            .child(t!("ColorPicker.Lightness")),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .flex_1()
                            .h_8()
                            .child(self.render_slider_track(lightness_colors, cx))
                            .child(
                                Slider::new(sliders.lightness())
                                    .accessibility_label(t!("ColorPicker.Lightness"))
                                    .flex_1()
                                    .bg(cx.theme().transparent),
                            ),
                    )
                    .child(
                        div()
                            .w_10()
                            .text_xs()
                            .text_color(label_color)
                            .text_align(TextAlign::Right)
                            .child(format!("{:.0}", slider_color.l * 100.)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .min_w_16()
                            .text_xs()
                            .text_color(label_color)
                            .child(t!("ColorPicker.Alpha")),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .flex_1()
                            .h_8()
                            .child(self.render_slider_track_gradient(alpha_start, alpha_end, cx))
                            .child(
                                Slider::new(sliders.alpha())
                                    .accessibility_label(t!("ColorPicker.Alpha"))
                                    .flex_1()
                                    .bg(cx.theme().transparent),
                            ),
                    )
                    .child(
                        div()
                            .w_10()
                            .text_xs()
                            .text_color(label_color)
                            .text_align(TextAlign::Right)
                            .child(format!("{:.0}", slider_color.a * 100.)),
                    ),
            )
    }

    fn render_slider_track(&self, colors: Vec<Hsla>, _: &App) -> impl IntoElement {
        h_flex()
            .absolute()
            .left_0()
            .right_0()
            .h_2_5()
            .overflow_hidden()
            .children(
                colors
                    .into_iter()
                    .map(|color| div().flex_1().h_full().bg(color)),
            )
    }

    fn render_slider_track_gradient(&self, start: Hsla, end: Hsla, _: &App) -> impl IntoElement {
        div()
            .absolute()
            .left_0()
            .right_0()
            .h_2_5()
            .overflow_hidden()
            .bg(linear_gradient(
                90.,
                linear_color_stop(start, 0.),
                linear_color_stop(end, 1.),
            ))
    }
}

impl Sizable for ColorPicker {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Focusable for ColorPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Styled for ColorPicker {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ColorPicker {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.read(cx);
        let display_title: SharedString = if let Some(value) = state.value() {
            value.to_hex()
        } else {
            "".to_string()
        }
        .into();

        let open = state.is_open();
        let value = state.value();
        let focus_handle = self.state.focus_handle(cx);
        let focused = focus_handle.is_focused(window);
        let open_state = self.state.clone();
        let popover_state = self.state.clone();

        BaseColorPicker::new(self.id.clone())
            .when(self.field, |this| this.w_full())
            .refine_style(&self.style)
            .open(open)
            .track_focus(&focus_handle)
            .when_some(
                self.accessibility_label
                    .clone()
                    .or_else(|| self.label.clone()),
                |this, label| this.accessibility_label(label),
            )
            .when_some(self.accessibility_id.clone(), |this, id| {
                this.accessibility_id(id)
            })
            .on_open_change(move |open, window, cx| {
                open_state.update(cx, |state, cx| change_open(state, open, window, cx));
            })
            .child(
                Popover::new("popover")
                    .anchor(self.anchor)
                    .open(open)
                    .w_72()
                    .on_open_change(move |open: &bool, window, cx| {
                        popover_state.update(cx, |state, cx| change_open(state, *open, window, cx));
                    })
                    .when(self.field, |this| {
                        this.trigger_style(StyleRefinement::default().w_full())
                    })
                    .trigger(ColorPickerButton {
                        id: "trigger".into(),
                        size: self.size,
                        label: self.label.clone(),
                        value,
                        tooltip: if display_title.is_empty() || self.field {
                            None
                        } else {
                            Some(display_title)
                        },
                        icon: self.icon.clone(),
                        selected: false,
                        field: self.field,
                        focused,
                        placeholder: self.placeholder.clone(),
                    })
                    // The popover drops its content while closed, so building the
                    // palette swatches or slider tracks then is wasted work.
                    .when(open, |this| this.child(self.render_colors(window, cx))),
            )
    }
}

/// A color picker drawn as a framed field, like a [`Select`](crate::select::Select).
///
/// The field shows a swatch of the current color and its hex value; clicking
/// anywhere on it opens the same popover as [`ColorPicker`]. Use it in forms,
/// where a control is expected to share the height and frame of the inputs
/// around it; use [`ColorPicker`] for a compact swatch in a toolbar.
#[derive(IntoElement)]
pub struct ColorSelect {
    picker: ColorPicker,
}

impl ColorSelect {
    /// Create a new color select with the given [`ColorPickerState`].
    pub fn new(state: &Entity<ColorPickerState>) -> Self {
        let mut picker = ColorPicker::new(state);
        picker.id = ("color-select", state.entity_id()).into();
        picker.field = true;
        Self { picker }
    }

    /// Set the featured colors shown at the top of the palette.
    pub fn featured_colors(mut self, colors: Vec<Hsla>) -> Self {
        self.picker = self.picker.featured_colors(colors);
        self
    }

    /// Set the text shown while no color is selected.
    ///
    /// Default is the same placeholder as [`Select`](crate::select::Select).
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.picker.placeholder = Some(placeholder.into());
        self
    }

    /// Set the name a screen reader announces.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.picker = self.picker.accessibility_label(label);
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.picker = self.picker.accessibility_id(id);
        self
    }
}

impl Sizable for ColorSelect {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.picker = self.picker.with_size(size);
        self
    }
}

impl Focusable for ColorSelect {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Styled for ColorSelect {
    fn style(&mut self) -> &mut StyleRefinement {
        self.picker.style()
    }
}

impl RenderOnce for ColorSelect {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.picker.render(window, cx)
    }
}

/// Opens or closes the picker for the user. Closing it drops a color that was
/// typed or hovered but not chosen, so the next opening starts from the value.
fn change_open(
    state: &mut ColorPickerState,
    open: bool,
    window: &mut Window,
    cx: &mut Context<ColorPickerState>,
) {
    if !open {
        state.clear_preview(window, cx);
    }
    state.set_open(open, cx);
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Context, Render, TestAppContext, VisualTestContext, px};

    use super::*;

    struct PaletteHarness {
        state: Entity<ColorPickerState>,
    }

    impl Render for PaletteHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let color = color_palettes()[0][0];
            ColorPicker::new(&self.state)
                .featured_colors(vec![color, color])
                .render_palette_panel(cx)
                .into_any_element()
        }
    }

    #[gpui::test]
    fn repeated_palette_colors_have_independent_focus_stops(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|window, cx| PaletteHarness {
            state: cx.new(|cx| ColorPickerState::new(window, cx)),
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let swatch_count = 2 + color_palettes().iter().map(Vec::len).sum::<usize>();
            let mut focused = Vec::new();
            for _ in 0..swatch_count {
                window.focus_next(cx);
                let handle = window.focused(cx).expect("each swatch is focusable");
                assert!(
                    !focused.contains(&handle),
                    "equal colors must not share element identity or a focus stop"
                );
                focused.push(handle);
            }
            window.focus_next(cx);
            assert_eq!(window.focused(cx), focused.first().cloned());
        });
    }

    struct OpenPickerHarness {
        state: Entity<ColorPickerState>,
    }

    impl Render for OpenPickerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div()
                    .absolute()
                    .left(px(400.))
                    .top(px(200.))
                    .child(ColorPicker::new(&self.state)),
            )
        }
    }

    /// The popover is 72 units wide, which fits the eleven swatches of a
    /// palette row exactly. The twelve default featured colors are one
    /// swatch wider than that, and with the row shrinking they came out as
    /// 18x20 rectangles instead of 20x20 squares.
    #[gpui::test]
    fn featured_colors_keep_their_swatch_size_in_the_palette(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_view, cx) = cx.add_window_view(|window, cx| {
            let state =
                cx.new(|cx| ColorPickerState::new(window, cx).default_value(hsla(0., 1., 0.5, 1.)));
            state.update(cx, |state, cx| state.set_open(true, cx));
            OpenPickerHarness { state }
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let first = cx
            .debug_bounds("featured-swatch-first")
            .expect("the featured row draws its first swatch");
        let last = cx
            .debug_bounds("featured-swatch-last")
            .expect("the featured row draws its last swatch");
        assert_eq!(
            first.size,
            gpui::size(px(20.), px(20.)),
            "a featured swatch must keep its 20x20 square, got {first:?}"
        );
        assert_eq!(
            last.size,
            gpui::size(px(20.), px(20.)),
            "a featured swatch must keep its 20x20 square, got {last:?}"
        );
    }

    /// The labels beside the sliders are plain text, so each slider carries
    /// its own name for assistive technology.
    #[gpui::test]
    fn every_slider_is_named(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let state =
                cx.new(|cx| ColorPickerState::new(window, cx).default_value(hsla(0., 1., 0.5, 1.)));
            state.update(cx, |state, cx| state.set_open(true, cx));
            OpenPickerHarness { state }
        });
        let state = view.read_with(cx, |view, _| view.state.clone());
        cx.update(|_, cx| state.update(cx, |state, cx| state.set_active_tab(1, cx)));
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility tree");
        let tree: serde_json::Value = serde_json::from_str(&json).expect("valid tree json");
        let mut sliders = tree["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .map(|node| &node["aria"])
            .filter(|aria| aria["role"] == "Slider")
            .map(|aria| aria["label"].as_str().map(str::to_string))
            .collect::<Vec<_>>();
        sliders.sort();
        let mut expected = [
            t!("ColorPicker.Hue"),
            t!("ColorPicker.Saturation"),
            t!("ColorPicker.Lightness"),
            t!("ColorPicker.Alpha"),
        ]
        .map(|label| Some(label.to_string()))
        .to_vec();
        expected.sort();
        assert_eq!(sliders, expected);
    }

    #[gpui::test]
    fn an_explicit_accessibility_label_replaces_the_visible_one(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let state = cx.new(|cx| ColorPickerState::new(window, cx));

            let plain = ColorPicker::new(&state).label("Color");
            assert_eq!(plain.accessibility_label, None);
            assert_eq!(plain.label.as_deref(), Some("Color"));

            let named = ColorPicker::new(&state)
                .label("Color")
                .accessibility_label("Text color");
            assert_eq!(
                named.accessibility_label.as_deref(),
                Some("Text color"),
                "an explicit name must win over the visible label"
            );
            assert_eq!(
                named.label.as_deref(),
                Some("Color"),
                "and must not change what is drawn"
            );
        });
    }

    #[gpui::test]
    fn test_color_select_builder(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let state = cx.new(|cx| ColorPickerState::new(window, cx));
            let select = ColorSelect::new(&state)
                .large()
                .placeholder("Pick a color")
                .accessibility_label("Theme color")
                .featured_colors(vec![hsla(0., 1., 0.5, 1.)]);

            assert!(select.picker.field);
            assert_eq!(select.picker.size, Size::Large);
            assert_eq!(select.picker.placeholder.as_deref(), Some("Pick a color"));
            assert_eq!(
                select.picker.accessibility_label.as_deref(),
                Some("Theme color")
            );
            assert_eq!(
                select.picker.featured_colors.as_ref().map(Vec::len),
                Some(1)
            );
        });
    }

    /// A color typed or hovered but not chosen is only a preview, so it is gone
    /// once the picker closes.
    #[gpui::test]
    fn closing_the_picker_drops_a_color_that_was_not_chosen(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let state =
                cx.new(|cx| ColorPickerState::new(window, cx).default_value(hsla(0., 1., 0.5, 1.)));
            state.update(cx, |state, cx| state.set_open(true, cx));
            OpenPickerHarness { state }
        });
        let state = view.read_with(cx, |view, _| view.state.clone());
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.update(|window, cx| {
            let input = state.read(cx).hex_input().clone();
            input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
        });
        cx.simulate_input("#0000FF");
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.read(|cx| {
            let state = state.read(cx);
            assert_eq!(
                state.preview().map(|color| color.to_hex()).as_deref(),
                Some("#0000FF")
            );
        });

        let closed_on_red = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes("escape");
            cx.update(|window, cx| crate::test_redraw(window, cx));
            cx.read(|cx| {
                let state = state.read(cx);
                assert!(!state.is_open());
                assert_eq!(state.preview(), Some(hsla(0., 1., 0.5, 1.)));
                assert_eq!(state.hex_input().read(cx).value().as_ref(), "#FF0000");
                assert_eq!(state.sliders().hue().read(cx).value().start(), 0.);
            });
        };
        closed_on_red(cx);

        // An unfinished color sets no preview, and is dropped too.
        cx.update(|_, cx| state.update(cx, |state, cx| state.set_open(true, cx)));
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.update(|window, cx| {
            let input = state.read(cx).hex_input().clone();
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.simulate_keystrokes("end backspace");
        cx.read(|cx| {
            let state = state.read(cx);
            assert_eq!(state.hex_input().read(cx).value().as_ref(), "#FF000");
            assert_eq!(state.preview(), state.value());
        });
        closed_on_red(cx);
    }

    struct SelectHarness {
        state: Entity<ColorPickerState>,
    }

    impl Render for SelectHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(gpui::px(400.)).child(ColorSelect::new(&self.state))
        }
    }

    struct AnchorHarness {
        state: Entity<ColorPickerState>,
        anchor: Anchor,
    }

    impl Render for AnchorHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div()
                    .absolute()
                    .left(px(400.))
                    .top(px(200.))
                    .child(ColorPicker::new(&self.state).anchor(self.anchor)),
            )
        }
    }

    /// `anchor` is a public builder, so it must place the popover on the named
    /// corner of the trigger instead of always using the default top-left.
    #[gpui::test]
    fn anchor_places_the_popover_on_the_named_corner(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, window) = cx.add_window_view(|window, cx| {
            let state = cx.new(|cx| ColorPickerState::new(window, cx));
            state.update(cx, |state, cx| state.set_open(true, cx));
            AnchorHarness {
                state,
                anchor: Anchor::TopLeft,
            }
        });
        window.update(|window, cx| crate::test_redraw(window, cx));
        window.update(|window, cx| crate::test_redraw(window, cx));
        let top_left = window
            .debug_bounds("color-picker-panel")
            .expect("the open picker draws its panel");

        window.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.anchor = Anchor::BottomRight;
                cx.notify();
            });
            crate::test_redraw(window, cx);
        });
        window.update(|window, cx| crate::test_redraw(window, cx));
        let bottom_right = window
            .debug_bounds("color-picker-panel")
            .expect("the open picker draws its panel");

        assert!(
            bottom_right.left() < top_left.left() - px(50.),
            "BottomRight anchors the popover to the trigger's right edge while \
             TopLeft anchors it to the left edge: {top_left:?} vs {bottom_right:?}"
        );
    }

    #[gpui::test]
    fn a_click_anywhere_on_the_color_select_opens_the_picker(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| SelectHarness {
            state: cx.new(|cx| ColorPickerState::new(window, cx)),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let open = cx.update(|_, cx| view.read(cx).state.read(cx).is_open());
        assert!(!open, "the picker starts closed");

        // Far from the swatch, where only the field frame can take the click.
        cx.simulate_click(
            gpui::point(gpui::px(300.), gpui::px(16.)),
            Default::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let open = cx.update(|_, cx| view.read(cx).state.read(cx).is_open());
        assert!(open, "the whole field is the trigger, like a Select");
    }
}

#[derive(IntoElement)]
struct ColorPickerButton {
    id: ElementId,
    selected: bool,
    icon: Option<Icon>,
    value: Option<Hsla>,
    size: Size,
    label: Option<SharedString>,
    tooltip: Option<SharedString>,
    field: bool,
    focused: bool,
    placeholder: Option<SharedString>,
}

impl Selectable for ColorPickerButton {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl Sizable for ColorPickerButton {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl ColorPickerButton {
    /// The framed trigger of a [`ColorSelect`]: the swatch, the hex value and
    /// a caret, laid out like a [`Select`](crate::select::Select) trigger.
    fn render_field(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let (bg, fg) = input_style(cx);
        let outline_visible = self.selected || self.focused;

        h_flex()
            .id(self.id)
            .w_full()
            .gap_2()
            .bg(bg)
            .text_color(fg)
            .border_1()
            .border_color(cx.theme().input)
            .rounded(cx.theme().radius)
            .input_size(self.size)
            .input_text_size(self.size)
            .when(outline_visible, |this| {
                this.border_color(cx.theme().ring)
                    .focus_ring_style(window, cx)
            })
            .child(
                div()
                    .id("swatch")
                    .flex_shrink_0()
                    .border_1()
                    .border_color(cx.theme().input)
                    .rounded(cx.theme().radius / 2.)
                    .map(|this| match self.size {
                        Size::XSmall => this.size_3(),
                        Size::Small => this.size_3p5(),
                        Size::Large => this.size_5(),
                        _ => this.size_4(),
                    })
                    .when_some(self.value, |this, value| {
                        this.bg(value).border_color(value.darken(0.3))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .map(|this| match self.value {
                        Some(value) => this.child(value.to_hex()),
                        None => this.text_color(cx.theme().muted_foreground).child(
                            self.placeholder
                                .unwrap_or_else(|| t!("Select.placeholder").into()),
                        ),
                    }),
            )
            .child(Caret::new(self.size).text_color(cx.theme().muted_foreground))
            .into_any_element()
    }
}

impl RenderOnce for ColorPickerButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.field {
            return self.render_field(window, cx);
        }

        let has_icon = self.icon.is_some();
        h_flex()
            .id(self.id)
            .gap_2()
            .children(self.icon)
            .when(!has_icon, |this| {
                this.child(
                    div()
                        .id("square")
                        .bg(cx.theme().tokens.background)
                        .border_1()
                        .border_color(cx.theme().input)
                        .rounded(cx.theme().radius)
                        .overflow_hidden()
                        .size_with(self.size)
                        .when_some(self.value, |this, value| {
                            this.bg(value)
                                .border_color(value.darken(0.3))
                                .when(self.selected, |this| this.border_2())
                        })
                        .when_some(self.tooltip, |this, tooltip| {
                            this.managed_tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                        }),
                )
            })
            .when_some(self.label, |this, label| this.child(label))
            .into_any_element()
    }
}
