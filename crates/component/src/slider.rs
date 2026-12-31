use std::sync::Arc;

use crate::{
    ActiveTheme, AxisExt, StyledExt, ThemeStyled as _,
    styled::{DISABLED_OPACITY, opaque_background},
};
pub use gpui_base::ValueMapping;
#[allow(deprecated)]
pub use gpui_base::slider::{SliderEvent, SliderScale, SliderState, SliderValue};
use gpui_base::{
    LogicalStyledExt as _, Slider as BaseSlider, SliderIndicator, SliderThumb, SliderTrack, spring,
};

use gpui::{
    App, Axis, Background, Corners, DefiniteLength, ElementId, Entity, EntityId, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Rems,
    RenderOnce, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Window,
    div, prelude::FluentBuilder as _, px, relative, rems,
};

/// Offset that centers the 1rem thumb across the 0.375rem bar.
const THUMB_CROSS_OFFSET: Rems = rems(-0.3125);
/// Offset that centers the 1rem thumb on its value along the bar.
const THUMB_MAIN_OFFSET: Rems = rems(-0.5);
/// Width of the translucent ring that grows outside a hovered thumb.
const THUMB_RING_WIDTH: Pixels = px(3.);
/// Opacity of the fully grown thumb ring.
const THUMB_RING_OPACITY: f32 = 0.5;
/// Opacity of the thumb's outline, relative to the fill's color.
const THUMB_BORDER_OPACITY: f32 = 0.5;
/// Opacity of the unfilled track, relative to the fill's color.
const TRACK_OPACITY: f32 = 0.2;
/// The animated hover ring of one thumb.
struct ThumbRing {
    interaction: Entity<ThumbInteraction>,
    width: Pixels,
    color: Hsla,
}

/// Pointer state of one thumb, written by its own listeners and read on the
/// next frame to size the ring.
#[derive(Default)]
struct ThumbInteraction {
    hovered: bool,
    pressed: bool,
}

impl ThumbInteraction {
    /// The ring shows while the pointer is over the thumb, and stays while the
    /// thumb is dragged: dragging moves the thumb under the pointer, so hover
    /// alone drops out for a frame on every move and the ring would flicker.
    fn is_active(&self) -> bool {
        self.hovered || self.pressed
    }
}

impl ThumbRing {
    /// Samples the ring for the `start` or end thumb of the slider `id`. The ring
    /// also shows while the thumb is `focused`: the one the keys move.
    fn new(
        id: EntityId,
        start: bool,
        focused: bool,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let channel = if start { "start" } else { "end" };
        let interaction = window.use_keyed_state(
            ElementId::NamedChild(Arc::new(("slider-thumb-ring", id).into()), channel.into()),
            cx,
            |_, _| ThumbInteraction::default(),
        );
        let progress = spring(
            (("slider-thumb-ring", id), channel),
            if focused || interaction.read(cx).is_active() {
                1.
            } else {
                0.
            },
            cx.theme().motion_tokens().spring_control,
            window,
            cx,
        );

        Self {
            interaction,
            width: THUMB_RING_WIDTH * progress,
            color: color.alpha(THUMB_RING_OPACITY * progress),
        }
    }

    /// Returns a listener that records whether the thumb is being pressed.
    fn press_listener<E>(&self, pressed: bool) -> impl Fn(&E, &mut Window, &mut App) + use<E> {
        let interaction = self.interaction.clone();
        move |_, _, cx| {
            interaction.update(cx, |interaction, cx| {
                if interaction.pressed != pressed {
                    interaction.pressed = pressed;
                    cx.notify();
                }
            });
        }
    }
}

/// A Slider element.
#[derive(IntoElement)]
pub struct Slider {
    state: Entity<SliderState>,
    axis: Axis,
    style: StyleRefinement,
    disabled: bool,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    reverse: bool,
    tab_stop: bool,
    tab_index: isize,
}

impl Slider {
    /// Create a new [`Slider`] element bind to the [`SliderState`].
    pub fn new(state: &Entity<SliderState>) -> Self {
        Self {
            axis: Axis::Horizontal,
            state: state.clone(),
            style: StyleRefinement::default(),
            disabled: false,
            accessibility_label: None,
            accessibility_id: None,
            reverse: false,
            tab_stop: true,
            tab_index: 0,
        }
    }

    /// As a horizontal slider.
    pub fn horizontal(mut self) -> Self {
        self.axis = Axis::Horizontal;
        self
    }

    /// As a vertical slider.
    pub fn vertical(mut self) -> Self {
        self.axis = Axis::Vertical;
        self
    }

    /// Set the disabled state of the slider, default: false
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Sets the label exposed to accessibility clients.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Set the tab stop for the slider, default is true.
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    /// Set the tab index for the slider, default is 0.
    pub fn tab_index(mut self, tab_index: isize) -> Self {
        self.tab_index = tab_index;
        self
    }

    /// Reverse the filled (highlighted) side of the track, default: false.
    ///
    /// By default the track is filled from the min end to the thumb. With
    /// `reverse`, the fill goes from the thumb to the max end instead — useful
    /// when the slider represents a remaining amount (e.g. time left).
    ///
    /// This only changes the visual fill; values, events and interactions are
    /// unaffected. It applies to single-value sliders and is ignored for
    /// range sliders.
    pub fn reverse(mut self) -> Self {
        self.reverse = true;
        self
    }
}

impl Styled for Slider {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let axis = self.axis;
        let state = self.state.read(cx);
        let is_range = state.value().is_range();
        let percentage = state.percentage();
        let (bar_start, bar_end) = if self.reverse && !is_range {
            // Fill from the thumb to the max end (remaining side).
            (relative(percentage.end), relative(0.))
        } else {
            (relative(percentage.start), relative(1. - percentage.end))
        };
        let rem_size = window.rem_size();

        let bar_color = self
            .style
            .background
            .clone()
            .and_then(|bg| bg.color())
            .unwrap_or(cx.theme().tokens.slider_bar.into());
        let thumb_bg: Background = self
            .style
            .text
            .color
            .map(Into::into)
            .unwrap_or_else(|| cx.theme().tokens.slider_thumb.into());
        let disabled = self.disabled;
        let (track_bg, fill_bg, thumb_bg) = if disabled {
            let track_opacity = TRACK_OPACITY * DISABLED_OPACITY;
            // The fill lies on the track, so it only adds what the track lacks.
            let fill_opacity = (DISABLED_OPACITY - track_opacity) / (1. - track_opacity);
            (
                bar_color.opacity(track_opacity),
                bar_color.opacity(fill_opacity),
                thumb_bg.opacity(DISABLED_OPACITY),
            )
        } else {
            (bar_color.opacity(TRACK_OPACITY), bar_color, thumb_bg)
        };
        let disabled_thumb_border = bar_color
            .as_solid()
            .unwrap_or(cx.theme().slider_bar)
            .opacity(THUMB_BORDER_OPACITY * DISABLED_OPACITY);
        let corner_radii = self.style.corner_radii.clone();
        // The track is a pill by default, and square when the theme squares its
        // corners. A caller's own corner radii still win.
        let default_radius = cx.theme().radius_full();
        let radius = Corners {
            top_left: corner_radii
                .top_left
                .map(|v| v.to_pixels(rem_size))
                .unwrap_or(default_radius),
            top_right: corner_radii
                .top_right
                .map(|v| v.to_pixels(rem_size))
                .unwrap_or(default_radius),
            bottom_left: corner_radii
                .bottom_left
                .map(|v| v.to_pixels(rem_size))
                .unwrap_or(default_radius),
            bottom_right: corner_radii
                .bottom_right
                .map(|v| v.to_pixels(rem_size))
                .unwrap_or(default_radius),
        };

        let ring_color = cx.theme().ring;
        let entity_id = self.state.entity_id();
        let focus_handle = window
            .use_keyed_state(("slider-focus", entity_id), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let is_focused = focus_handle.is_focused(window);
        let start_ring =
            is_range.then(|| ThumbRing::new(entity_id, true, false, ring_color, window, cx));
        // The keys move the end thumb, so it carries the focus ring.
        let end_ring = ThumbRing::new(entity_id, false, is_focused, ring_color, window, cx);

        let thumb = |position: DefiniteLength, start: bool, ring: ThumbRing| {
            SliderThumb::new(&self.state)
                .axis(axis)
                .start(start)
                .disabled(self.disabled)
                .absolute()
                // In rems, like the thumb (`size_4`) and the bar (`h_1p5`)
                // they center it on, so they hold at any rem size.
                .when(axis.is_horizontal(), |this| {
                    this.top(THUMB_CROSS_OFFSET)
                        .inset_s(position, cx)
                        .ms(THUMB_MAIN_OFFSET, cx)
                })
                .when(axis.is_vertical(), |this| {
                    this.bottom(position)
                        .left(THUMB_CROSS_OFFSET)
                        .mb(THUMB_MAIN_OFFSET)
                })
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .rounded_full_style(cx)
                .size_4()
                // A disabled thumb stands on its value too. It is translucent,
                // so an opaque disc keeps the track from showing through it.
                .map(|this| {
                    if disabled {
                        this.bg(opaque_background(cx))
                            .border_1()
                            .border_color(disabled_thumb_border)
                    } else {
                        this.bg(bar_color.opacity(THUMB_BORDER_OPACITY)).p(px(1.))
                    }
                })
                .when(!disabled, |this| {
                    this.on_hover({
                        let interaction = ring.interaction.clone();
                        move |entered, _, cx| {
                            let entered = *entered;
                            interaction.update(cx, |interaction, cx| {
                                if interaction.hovered != entered {
                                    interaction.hovered = entered;
                                    cx.notify();
                                }
                            });
                        }
                    })
                    // The base thumb stops propagation on mouse down to own
                    // the drag, so the press is read in the capture phase.
                    .capture_any_mouse_down(ring.press_listener(true))
                    .capture_any_mouse_up(ring.press_listener(false))
                    .on_mouse_up_out(MouseButton::Left, ring.press_listener(false))
                })
                // The ring grows outward from the thumb's edge: inset by
                // its own width so its inner edge sits flush against it.
                .child(
                    div()
                        .flex_none()
                        .absolute()
                        .top(-ring.width)
                        .left(-ring.width)
                        .right(-ring.width)
                        .bottom(-ring.width)
                        .rounded_full_style(cx)
                        .border(ring.width)
                        .border_color(ring.color),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .size_full()
                        .rounded_full_style(cx)
                        .bg(thumb_bg),
                )
        };

        BaseSlider::new(&self.state)
            .axis(axis)
            .disabled(self.disabled)
            // Keep the current focus in the dispatch tree when the slider is
            // disabled while focused, so Tab can still leave in either direction.
            .when(!self.disabled || is_focused, |this| {
                this.track_focus(
                    &focus_handle
                        .tab_index(self.tab_index)
                        .tab_stop(self.tab_stop && !self.disabled),
                )
            })
            .when_some(self.accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .when(axis.is_vertical(), |this| this.h(px(120.)))
            .when(axis.is_horizontal(), |this| this.w_full())
            .refine_style(&self.style)
            .bg(cx.theme().transparent)
            .text_color(cx.theme().foreground)
            .child(
                SliderTrack::new(&self.state)
                    .axis(axis)
                    .disabled(self.disabled)
                    .flex()
                    .when(axis.is_horizontal(), |this| {
                        this.items_center().h_6().w_full()
                    })
                    .when(axis.is_vertical(), |this| {
                        this.justify_center().w_6().h_full()
                    })
                    .flex_shrink_0()
                    .child(
                        SliderIndicator::new(&self.state)
                            .relative()
                            .when(axis.is_horizontal(), |this| this.w_full().h_1p5())
                            .when(axis.is_vertical(), |this| this.h_full().w_1p5())
                            .bg(track_bg)
                            .when(!disabled, |this| {
                                this.active(|this| this.bg(bar_color.opacity(0.4)))
                            })
                            .corner_radii(radius)
                            .child(
                                div()
                                    .absolute()
                                    .when(axis.is_horizontal(), |this| {
                                        // The fill runs from the start edge: the right in RTL.
                                        this.h_full().inset_s(bar_start, cx).inset_e(bar_end, cx)
                                    })
                                    .when(axis.is_vertical(), |this| {
                                        this.w_full().bottom(bar_start).top(bar_end)
                                    })
                                    .bg(fill_bg)
                                    .rounded_full_style(cx),
                            )
                            .when_some(start_ring, |this, ring| {
                                this.child(thumb(relative(percentage.start), true, ring))
                            })
                            .child(thumb(relative(percentage.end), false, end_ring)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Context, Modifiers, Render, TestAppContext, point};

    use super::*;

    struct Harness {
        state: Entity<SliderState>,
        disabled: bool,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(100.))
                .h(px(24.))
                .child(Slider::new(&self.state).disabled(self.disabled))
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        disabled: bool,
    ) -> (&mut gpui::VisualTestContext, Entity<SliderState>) {
        harness_at(cx, disabled, 0.)
    }

    fn harness_at(
        cx: &mut TestAppContext,
        disabled: bool,
        value: f32,
    ) -> (&mut gpui::VisualTestContext, Entity<SliderState>) {
        cx.update(crate::theme::init);
        let state = cx.new(|_| SliderState::new().default_value(value));
        let result = state.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Harness { state, disabled });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, result)
    }

    /// The end thumb's size, and how far its center stands from the slider
    /// root's left edge.
    fn end_thumb(window: &Window, state: &Entity<SliderState>) -> (gpui::Size<Pixels>, Pixels) {
        use gpui_base::test_support as observation;

        let root = observation::find(window, &[], &("slider", state.entity_id()).into())
            .expect("the slider root is observed");
        let thumb = observation::find(window, &[], &("slider-thumb", 0u32).into())
            .expect("the end thumb is observed");
        (
            thumb.bounds().size,
            thumb.bounds().center().x - root.bounds().left(),
        )
    }

    // The observation helpers come from gpui-base's `test_support` module,
    // which exists only with the `test-support` feature.
    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn disabled_slider_keeps_its_thumb_on_the_value(cx: &mut TestAppContext) {
        let enabled = {
            let (cx, state) = harness_at(cx, false, 40.);
            cx.update(|window, _| end_thumb(window, &state))
        };
        let disabled = {
            let (cx, state) = harness_at(cx, true, 40.);
            cx.update(|window, _| end_thumb(window, &state))
        };
        assert_eq!(
            disabled, enabled,
            "disabling a slider changes its interaction, not where its thumb stands"
        );
    }

    #[gpui::test]
    fn pointer_updates_the_migrated_state(cx: &mut TestAppContext) {
        let (cx, state) = harness(cx, false);
        cx.simulate_click(point(px(50.), px(12.)), Modifiers::default());
        cx.update(|_, cx| assert!((state.read(cx).value().end() - 50.).abs() < 1.));
    }

    fn dragged(
        cx: &mut TestAppContext,
        value: impl Into<SliderValue>,
        from: f32,
        to: &[f32],
    ) -> SliderValue {
        cx.update(crate::theme::init);
        let state = cx.new(|_| SliderState::new().default_value(value));
        let harness = Harness {
            state: state.clone(),
            disabled: false,
        };
        let (_, cx) = cx.add_window_view(move |_, _| harness);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let at = |x: f32| point(px(x), px(12.));
        cx.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::default());
        for x in to {
            cx.simulate_mouse_move(at(*x), MouseButton::Left, Modifiers::default());
        }
        let end = to.last().copied().unwrap_or(from);
        cx.simulate_mouse_up(at(end), MouseButton::Left, Modifiers::default());
        cx.read_entity(&state, |state, _| state.value())
    }

    #[gpui::test]
    fn stacked_thumb_drag(cx: &mut TestAppContext) {
        assert_eq!(
            dragged(cx, (100., 100.), 98., &[90., 40.]),
            SliderValue::Range(40., 100.)
        );
        assert_eq!(
            dragged(cx, (0., 0.), 2., &[10., 60.]),
            SliderValue::Range(0., 60.)
        );
        assert_eq!(
            dragged(cx, (50., 50.), 50., &[45., 30.]),
            SliderValue::Range(30., 50.)
        );
        assert_eq!(
            dragged(cx, (50., 50.), 50., &[55., 70.]),
            SliderValue::Range(50., 70.)
        );
        assert_eq!(
            dragged(cx, (50., 50.), 56., &[53., 30.]),
            SliderValue::Range(30., 50.)
        );
    }

    #[gpui::test]
    fn separate_thumb_drag(cx: &mut TestAppContext) {
        assert_eq!(
            dragged(cx, (20., 60.), 60., &[40., 10., 5.]),
            SliderValue::Range(20., 20.)
        );
        assert_eq!(
            dragged(cx, (20., 60.), 20., &[40., 80., 90.]),
            SliderValue::Range(60., 60.)
        );
    }

    /// Moves focus as Tab does, then presses `keys`.
    fn tab_then_press(cx: &mut gpui::VisualTestContext, keys: &str) {
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes(keys);
    }

    #[gpui::test]
    fn tab_reaches_the_slider_and_keys_step_it(cx: &mut TestAppContext) {
        let (cx, state) = harness(cx, false);
        tab_then_press(cx, "right right");
        cx.update(|_, cx| assert_eq!(state.read(cx).value(), SliderValue::Single(2.)));
        cx.simulate_keystrokes("end");
        cx.update(|_, cx| assert_eq!(state.read(cx).value(), SliderValue::Single(100.)));
    }

    #[gpui::test]
    fn tab_skips_a_disabled_slider(cx: &mut TestAppContext) {
        let (cx, state) = harness(cx, true);
        tab_then_press(cx, "right end");
        cx.update(|_, cx| assert_eq!(state.read(cx).value(), SliderValue::Single(0.)));
    }

    #[gpui::test]
    fn disabled_slider_is_inert(cx: &mut TestAppContext) {
        let (cx, state) = harness(cx, true);
        cx.simulate_click(point(px(50.), px(12.)), Modifiers::default());
        cx.update(|_, cx| assert_eq!(state.read(cx).value(), SliderValue::Single(0.)));
    }
}
