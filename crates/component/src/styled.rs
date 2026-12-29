pub use crate::component_traits::{Collapsible, Disableable, Selectable};
pub use crate::sizing::{Sizable, Size, StyleSized};
use gpui::{
    AnyElement, App, Bounds, BoxShadow, Corners, Div, Edges, Element, ElementId, FocusHandle,
    GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    ParentElement, Pixels, StyleRefinement, Styled, Window, canvas, div, hsla,
    prelude::FluentBuilder as _, px,
};
pub use gpui_base::{FocusableExt, RoleOverride, StyledExt, box_shadow, h_flex, v_flex};
use std::{cell::RefCell, rc::Rc};

use crate::ActiveTheme as _;

pub(crate) const FOCUS_RING_WIDTH: Pixels = px(3.);
pub(crate) const FOCUS_RING_OPACITY: f32 = 0.5;
/// Opacity of a disabled control, which looks as if the whole enabled control
/// had been composited once at it.
///
/// GPUI's element opacity multiplies the alpha of each primitive instead, so it
/// gives that look only to parts that do not overlap. A mark or text on a fill
/// takes its color from [`disabled_on_fill`], and a border in the color of its
/// fill is not drawn.
pub(crate) const DISABLED_OPACITY: f32 = 0.5;
/// Gap between a borderless element's edge and a focus line drawn off it, in rem.
const FOCUS_LINE_GAP: f32 = 0.125;

/// Ink every layer of a surface's shadow carries — the `rgb(0 0 0 / 0.1)`
/// shadcn/ui spends at each elevation.
const SURFACE_SHADOW_INK: f32 = 0.1;

/// Ink of the hairline ring standing in for a popover's border.
///
/// shadcn/ui draws no border on a popup surface at all: its edge is a 1px
/// `rgb(0 0 0 / 0.1)` ring spent as a shadow layer. Because the ring is
/// translucent the shadow shows *through* it, which is what makes the edge read
/// as part of one grounded surface rather than as an outline with a separate
/// shadow below it. An opaque border cannot reproduce that — a border composites
/// over the element's own background, not over the shadow.
const POPOVER_RING_INK: f32 = 0.1;

/// Corner radius for a surface nested `inset` inside a frame whose corners
/// have radius `outer`, so the two read as concentric shapes: the band between
/// them stays even around the corner (design guide: `max(0, outer - gap)`).
pub(crate) fn concentric_radius(outer: Pixels, inset: Pixels) -> Pixels {
    (outer - inset).max(px(0.))
}

/// The disabled look of a mark or text drawn on a fill: opaque, so that the
/// faded fill does not show through. It assumes the control sits on the theme
/// background.
pub(crate) fn disabled_on_fill(color: Hsla, cx: &App) -> Hsla {
    opaque_background(cx).blend(color.opacity(DISABLED_OPACITY))
}

/// The theme background without its transparency, which a theme for a translucent
/// window may give it.
pub(crate) fn opaque_background(cx: &App) -> Hsla {
    let background = cx.theme().background;
    if !background.is_transparent() {
        background.alpha(1.)
    } else if cx.theme().is_dark() {
        gpui::black()
    } else {
        gpui::white()
    }
}

/// Draws `child` at [`DISABLED_OPACITY`] without a layout node of its own, so the
/// child is laid out as it is while enabled.
pub(crate) struct Faded {
    fade: Div,
    child: AnyElement,
}

impl Faded {
    pub(crate) fn new(child: impl IntoElement) -> Self {
        Self {
            fade: div().opacity(DISABLED_OPACITY),
            child: child.into_any_element(),
        }
    }
}

impl Element for Faded {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        self.fade.interactivity().prepaint(
            None,
            None,
            bounds,
            bounds.size,
            window,
            cx,
            |_, _, _, window, cx| {
                child.prepaint(window, cx);
            },
        )
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        self.fade
            .interactivity()
            .paint(None, None, bounds, None, window, cx, |_, window, cx| {
                child.paint(window, cx)
            })
    }
}

/// The colour of a popup surface's hairline ring in this theme.
///
/// shadcn spends black on it in light mode and white in dark
/// (`oklch(1 0 0 / 10%)`), so it follows the foreground rather than the border
/// token: a fixed black ring would all but vanish on a dark surface.
///
pub(crate) fn popover_ring(cx: &App) -> Hsla {
    cx.theme().foreground.alpha(POPOVER_RING_INK)
}

/// shadcn/ui's popup surface shadow — a hairline `ring` plus `shadow-md` — at
/// `strength` of its full ink.
///
/// Callers animating a surface in pass a rising `strength`; a resting surface
/// passes `1.0`.
///
/// The two blurred layers use Tailwind's radii **halved**, which is the
/// conversion CSS requires and not a taste adjustment. CSS defines a box
/// shadow's blur radius as twice the gaussian's standard deviation, while GPUI's
/// shader takes the field as the deviation itself (`gaussian(y, sigma)`).
/// Copying Tailwind's `6px` and `4px` across therefore spreads the shadow over
/// twice the distance, which is why [`Styled::shadow_md`] reads as a wide grey
/// haze next to a browser's compact one.
///
/// Measured against shadcn's own render, this lands within a luminance step of
/// it the whole way down the falloff.
///
/// The ring is taken as a colour rather than read from the theme here so that an
/// animation can hold it across frames, where no `App` is in hand.
pub(crate) fn popover_shadow(ring: Hsla, strength: f32) -> Vec<BoxShadow> {
    let strength = strength.clamp(0., 1.);
    let ink = hsla(0., 0., 0., SURFACE_SHADOW_INK * strength);
    vec![
        // The ring, sitting in the 1px band outside the surface. No blur, so it
        // takes the shader's crisp path rather than the gaussian one.
        BoxShadow::new(px(0.), px(0.), ring.alpha(ring.a * strength))
            .blur_radius(px(0.))
            .spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(4.), ink)
            .blur_radius(px(3.))
            .spread_radius(px(-1.)),
        BoxShadow::new(px(0.), px(2.), ink)
            .blur_radius(px(2.))
            .spread_radius(px(-2.)),
    ]
}

/// `shadows` at `strength` of their own ink, for a surface that fades in or out.
///
/// GPUI paints a drop shadow *under* the surface and has no group compositing,
/// so a surface that is still translucent does not hide its own shadow. Fading
/// the ink faster than the surface keeps it out of sight until then.
pub(crate) fn faded_shadow(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
    let strength = strength.clamp(0., 1.);
    shadows
        .iter()
        .cloned()
        .map(|mut shadow| {
            shadow.color.a *= strength;
            shadow
        })
        .collect()
}

/// shadcn/ui's `shadow-lg`, the elevation it lifts a toast to.
///
/// A toast sits higher than a popover and is built differently: shadcn gives it
/// a real 1px border rather than the translucent ring it puts on a popup, so
/// there is no ring layer here. Its corner radius is left to the caller.
///
/// The radii are Tailwind's halved, for the reason [`popover_shadow`] explains.
pub(crate) fn toast_shadow() -> Vec<BoxShadow> {
    let ink = hsla(0., 0., 0., SURFACE_SHADOW_INK);
    vec![
        BoxShadow::new(px(0.), px(10.), ink)
            .blur_radius(px(7.5))
            .spread_radius(px(-3.)),
        BoxShadow::new(px(0.), px(4.), ink)
            .blur_radius(px(3.))
            .spread_radius(px(-4.)),
    ]
}

/// shadcn/ui's `shadow-sm`, the elevation it spends on a control raised out of
/// the container it sits in — the active pill of a segmented tab bar — at full
/// ink.
///
/// Unlike a popover or a toast this surface is not floating over the page: it
/// sits *inside* a trough only a few pixels wider than itself, and that trough
/// clips. Both are reasons to keep the falloff tight — there is no room for a
/// wide one, and a wide one would read as grime against the trough wall rather
/// than as lift.
///
/// The radii are Tailwind's halved, for the reason [`popover_shadow`] explains:
/// CSS defines a box shadow's blur radius as twice the gaussian's standard
/// deviation, while GPUI's shader takes the field as the deviation itself
/// (`gaussian(y, sigma)`). Copying Tailwind's `3px` and `2px` across therefore
/// spreads the shadow over twice the distance, which is why
/// [`Styled::shadow_sm`] leaves a haze around a 24px pill where shadcn draws a
/// compact line.
pub(crate) fn raised_shadow() -> Vec<BoxShadow> {
    let ink = hsla(0., 0., 0., SURFACE_SHADOW_INK);
    vec![
        BoxShadow::new(px(0.), px(1.), ink).blur_radius(px(1.5)),
        BoxShadow::new(px(0.), px(1.), ink)
            .blur_radius(px(1.))
            .spread_radius(px(-1.)),
    ]
}

/// Finished styles that read the theme.
///
/// Separate from [`StyledExt`], which holds neutral helpers that make no
/// visual decisions. Everything here does: it reaches into the theme and
/// produces a specific look, which is why it belongs above the base layer.
pub trait ThemeStyled: Styled + Sized {
    /// Give this element the focus appearance the framework's own controls
    /// use: its border tinted with the focus colour, and the ring outside it.
    ///
    /// The ring is dropped when [`crate::Theme::focus_ring`] is off, leaving
    /// the tinted border — an application whose layout clips its containers can
    /// turn it off rather than finding room for the ring in each of them. An
    /// element without a border draws a 1px line on its edge instead, so
    /// borderless controls still show focus.
    ///
    /// Calling this turns the ring on; gate it with `when` for the conditions
    /// that decide whether the control shows one at all — its focus state,
    /// [`FocusableExt::focus_ring`], appearance, and so on.
    ///
    /// The ring sits outside the element's border, so an ancestor that clips
    /// its content will cut it off — leave it a few pixels of room, or don't
    /// clip.
    fn focus_ring_style(self, window: &Window, cx: &App) -> Self
    where
        Self: ParentElement;

    /// Give this element the surface, edge, shadow and radius of a popover.
    ///
    /// This is the one surface every popup shares — Popover, PopupMenu, Select,
    /// Combobox, DatePicker and the editor's hover popovers — so they cannot
    /// drift apart. See [`popover_shadow`] for what the shadow is modelled on.
    fn popover_style(self, cx: &App) -> Self;

    /// Round this element as far as its size allows — a circle if it is square,
    /// a pill if it is not — unless the theme squares its corners.
    ///
    /// Use this instead of [`gpui::Styled::rounded_full`] on anything the theme
    /// owns. A hardcoded `rounded_full` survives [`crate::Theme::radius`] being
    /// set to zero, which leaves avatars, badge dots and slider thumbs round in
    /// a UI that is square everywhere else. See [`crate::Theme::radius_full`].
    fn rounded_full_style(self, cx: &App) -> Self {
        self.rounded(cx.theme().radius_full())
    }
}

impl<T: Styled + Sized> ThemeStyled for T {
    /// Draw the focus ring the framework's own controls use.
    ///
    /// Calling this turns the ring on; gate it with `when` for the conditions
    /// that decide whether the control shows one at all — its focus state,
    /// [`crate::FocusableExt::focus_ring`], appearance, and so on.
    ///
    /// The ring sits outside the element's border, so an ancestor that clips
    /// its content will cut it off — leave it a few pixels of room, or don't
    /// clip.
    fn focus_ring_style(self, window: &Window, cx: &App) -> Self
    where
        Self: ParentElement,
    {
        focus_style(self, FocusLine::Edge, window, cx)
    }

    fn popover_style(self, cx: &App) -> Self {
        let theme = cx.theme();
        // No border: the edge is the ring inside `popover_shadow`, which is how
        // shadcn draws it and the only way the shadow can show through it.
        self.bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow(popover_shadow(popover_ring(cx), 1.))
            .rounded(theme.radius)
    }
}

fn border_widths(style: &StyleRefinement, rem_size: Pixels) -> Edges<Pixels> {
    let width = |value: Option<gpui::AbsoluteLength>| {
        value.map(|v| v.to_pixels(rem_size)).unwrap_or_default()
    };
    let widths = &style.border_widths;
    Edges {
        top: width(widths.top),
        bottom: width(widths.bottom),
        left: width(widths.left),
        right: width(widths.right),
    }
}

fn corner_radii(style: &StyleRefinement, rem_size: Pixels) -> Corners<Pixels> {
    let radius = |value: Option<gpui::AbsoluteLength>| {
        value.map(|v| v.to_pixels(rem_size)).unwrap_or_default()
    };
    let radii = &style.corner_radii;
    Corners {
        top_left: radius(radii.top_left),
        top_right: radius(radii.top_right),
        bottom_left: radius(radii.bottom_left),
        bottom_right: radius(radii.bottom_right),
    }
}

fn corner_radii_refinement(radius: Corners<Pixels>) -> StyleRefinement {
    let mut style = StyleRefinement::default();
    style.corner_radii.top_left = Some(radius.top_left.into());
    style.corner_radii.top_right = Some(radius.top_right.into());
    style.corner_radii.bottom_left = Some(radius.bottom_left.into());
    style.corner_radii.bottom_right = Some(radius.bottom_right.into());
    style
}

/// Where a borderless element draws its 1px focus line when
/// [`crate::Theme::focus_ring`] is off.
#[derive(Clone, Copy)]
pub(crate) enum FocusLine {
    /// On the element's edge, in the `ring` colour. For elements whose
    /// content sits clear of the edge and that have no fill of their own.
    Edge,
    /// Inset from the edge, in the given colour. For filled elements, where
    /// the `ring` colour can land close to the fill; pass a colour that
    /// contrasts with it, such as the element's foreground.
    Inside(Hsla),
    /// Just outside the edge, in the `ring` colour. For elements with no
    /// padding, where a line on the edge would touch their text.
    Outside,
}

/// Whether a control that acts on a click should show that `focus_handle`
/// holds focus: only when the last input was the keyboard, as CSS
/// `:focus-visible` decides for buttons and checkboxes. A click, or the focus
/// a dialog hands its first control when it opens, draws no ring.
///
/// Text fields don't use this. Their ring marks where typing goes, so they
/// show it however they got focus.
pub(crate) fn is_focus_visible(focus_handle: &FocusHandle, window: &Window) -> bool {
    focus_handle.is_focused(window) && window.last_input_was_keyboard()
}

/// Style a focused element as [`ThemeStyled::focus_ring_style`] does, with
/// `line` choosing where a borderless element draws its focus line.
pub(crate) fn focus_style<T: Styled + ParentElement>(
    element: T,
    line: FocusLine,
    window: &Window,
    cx: &App,
) -> T {
    focus_style_in(element, line, None, window, cx)
}

/// As [`focus_style`], with the outside ring painted by `layer` when given.
pub(crate) fn focus_style_in<T: Styled + ParentElement>(
    mut element: T,
    line: FocusLine,
    layer: Option<&FocusRingLayer>,
    window: &Window,
    cx: &App,
) -> T {
    let theme = cx.theme();
    if theme.focus_ring {
        return focus_ring_in(
            element.border_color(theme.ring),
            window,
            theme.ring.alpha(FOCUS_RING_OPACITY),
            layer,
        );
    }

    // The ring is painted outside the border, so a clipping ancestor cuts it
    // off. An application whose layout clips heavily turns it off in the theme
    // and keeps the tinted border, which takes no space.
    let rem_size = window.rem_size();
    if border_widths(element.style(), rem_size).any(|width| *width > Pixels::ZERO) {
        return element.border_color(theme.ring);
    }

    let gap = rem_size * FOCUS_LINE_GAP;
    let (color, inset) = match line {
        FocusLine::Edge => (theme.ring, Pixels::ZERO),
        FocusLine::Inside(color) => (color, gap),
        FocusLine::Outside => (theme.ring, -gap),
    };
    // Shrinking or growing the box by `inset` keeps the line concentric with
    // the element's own corners.
    let radius =
        corner_radii(element.style(), rem_size).map(|value| (*value - inset).max(Pixels::ZERO));
    element.child(
        div()
            .when(cfg!(test), |this| {
                this.debug_selector(|| "focus-ring".into())
            })
            .flex_none()
            .absolute()
            .top(inset)
            .left(inset)
            .right(inset)
            .bottom(inset)
            .border_1()
            .border_color(color)
            .refine_style(&corner_radii_refinement(radius)),
    )
}

/// Paint only the outside band, preserving translucent control backgrounds.
pub(crate) fn focus_ring<T: Styled + ParentElement>(element: T, window: &Window, color: Hsla) -> T {
    focus_ring_in(element, window, color, None)
}

/// As [`focus_ring`], but when `layer` is given the band is painted by that
/// layer's [`FocusRingLayer::overlay`] instead of in place.
pub(crate) fn focus_ring_in<T: Styled + ParentElement>(
    mut element: T,
    window: &Window,
    color: Hsla,
    layer: Option<&FocusRingLayer>,
) -> T {
    let rem_size = window.rem_size();
    let border_widths = border_widths(element.style(), rem_size);
    let radius = corner_radii(element.style(), rem_size).map(|value| *value + FOCUS_RING_WIDTH);
    let inset = FOCUS_RING_WIDTH;
    let top = -(inset + border_widths.top);
    let left = -(inset + border_widths.left);
    let right = -(inset + border_widths.right);
    let bottom = -(inset + border_widths.bottom);

    if let Some(layer) = layer {
        // Only mark where the band goes; the layer paints it later.
        layer.0.borrow_mut().ring = Some((radius, color));
        let slot = layer.0.clone();
        return element.child(
            canvas(
                move |bounds, _, _| slot.borrow_mut().bounds = Some(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .top(top)
            .left(left)
            .right(right)
            .bottom(bottom),
        );
    }

    element.child(
        focus_ring_band(radius, color)
            .top(top)
            .left(left)
            .right(right)
            .bottom(bottom),
    )
}

/// Draw the focus ring just inside the element's edge instead of outside it.
///
/// [`ThemeStyled::focus_ring_style`] paints the ring outside the element, so
/// a clipping ancestor cuts it off. A control that lives in a container with
/// no room to spare -- an accordion header inside its card -- draws the ring
/// inward instead. Its width follows [`crate::Theme::focus_ring`]: the full
/// band when it is on, the 1px edge line when it is off.
pub(crate) fn focus_ring_inside<T: Styled + ParentElement>(
    mut element: T,
    window: &Window,
    cx: &App,
) -> T {
    let theme = cx.theme();
    let radius = corner_radii(element.style(), window.rem_size());
    let (width, color) = if theme.focus_ring {
        (FOCUS_RING_WIDTH, theme.ring.alpha(FOCUS_RING_OPACITY))
    } else {
        (px(1.), theme.ring)
    };
    element.child(
        focus_ring_band(radius, color)
            .border(width)
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.)),
    )
}

fn focus_ring_band(radius: Corners<Pixels>, color: Hsla) -> gpui::Div {
    div()
        .when(cfg!(test), |this| {
            this.debug_selector(|| "focus-ring".into())
        })
        .flex_none()
        .absolute()
        .border(FOCUS_RING_WIDTH)
        .border_color(color)
        .refine_style(&corner_radii_refinement(radius))
}

#[derive(Default)]
struct FocusRingSlot {
    ring: Option<(Corners<Pixels>, Hsla)>,
    bounds: Option<Bounds<Pixels>>,
}

/// Paints a child's outside focus ring above that child's later siblings.
///
/// Elements paint in tree order, so where siblings touch -- the items of a
/// segmented group -- the next item's fill covers the part of the ring that
/// lies over it. A group hands one layer to its items and places
/// [`overlay`](Self::overlay) after them; the focused item marks where its
/// ring goes, and the overlay paints it there once every item is painted.
#[derive(Clone, Default)]
pub(crate) struct FocusRingLayer(Rc<RefCell<FocusRingSlot>>);

impl FocusRingLayer {
    /// The element that paints the ring; place it after the group's items.
    pub(crate) fn overlay(&self) -> impl IntoElement {
        let slot = self.0.clone();
        canvas(
            move |_, window, cx| {
                let slot = slot.borrow();
                let ((radius, color), bounds) = (slot.ring?, slot.bounds?);
                let mut band = focus_ring_band(radius, color)
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .into_any_element();
                band.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                Some(band)
            },
            |_, band, window, cx| {
                if let Some(mut band) = band {
                    band.paint(window, cx);
                }
            },
        )
        .absolute()
        .size_0()
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Background, Context, Entity, Quad, Render, TestAppContext,
        VisualTestContext,
    };

    use super::*;
    use crate::{
        Theme, ThemeConfig,
        button::{Button, ButtonVariants as _, Toggle, ToggleVariants as _},
        checkbox::Checkbox,
        input::{InputGroup, InputGroupAddon, InputGroupButton},
        radio::Radio,
        setting::{SettingField, SettingGroup, SettingItem, SettingPage, Settings},
        slider::{Slider, SliderState},
        stepper::{Stepper, StepperItem},
        switch::Switch,
        tab::{Tab, TabBar, TabVariant},
    };

    struct Harness {
        slider: Entity<SliderState>,
        disabled: bool,
        build: fn(&Entity<SliderState>, bool) -> AnyElement,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(600.))
                .h(px(400.))
                .child((self.build)(&self.slider, self.disabled))
        }
    }

    /// The quads a control paints once it has settled.
    fn painted(
        cx: &mut TestAppContext,
        disabled: bool,
        build: fn(&Entity<SliderState>, bool) -> AnyElement,
    ) -> Vec<Quad> {
        cx.update(|cx| cx.set_reduce_motion(true));
        let slider = cx.new(|_| SliderState::new().default_value(50.));
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| Harness {
            slider,
            disabled,
            build,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            // A tab bar places its indicator from the bounds of the last frame,
            // and GPUI Fast does not render an unchanged view again.
            window.refresh();
            window.draw(cx).clear(cx);
            window.painted_quads()
        })
    }

    fn colors(quads: &[Quad]) -> Vec<(Background, Hsla)> {
        quads
            .iter()
            .map(|quad| (quad.background, quad.border_color))
            .collect()
    }

    fn use_gradient_primary(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            let config = serde_json::from_value::<ThemeConfig>(serde_json::json!({
                "name": "Gradient Primary",
                "mode": "light",
                "colors": { "primary.background": "linear-gradient(180deg, #111827, #020617)" }
            }))
            .unwrap();
            Theme::update(cx, |theme| theme.apply_config(&Rc::new(config)));
        });
    }

    #[gpui::test]
    fn a_disabled_control_does_not_look_enabled(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let controls: [(&str, fn(&Entity<SliderState>, bool) -> AnyElement); 3] = [
            ("slider", |state, disabled| {
                Slider::new(state).disabled(disabled).into_any_element()
            }),
            ("toggle", |_, disabled| {
                Toggle::new("toggle")
                    .outline()
                    .disabled(disabled)
                    .into_any_element()
            }),
            ("stepper", |_, disabled| {
                Stepper::new("stepper")
                    .selected_index(1)
                    .disabled(disabled)
                    .items([StepperItem::new(), StepperItem::new(), StepperItem::new()])
                    .into_any_element()
            }),
        ];
        for (name, build) in controls {
            let enabled = colors(&painted(cx, false, build));
            let disabled = colors(&painted(cx, true, build));
            assert!(!enabled.is_empty(), "{name} paints something");
            assert_ne!(enabled, disabled, "{name}");
        }
    }

    /// The fill is translucent, so a translucent border over it would come out
    /// as a darker outline.
    #[gpui::test]
    fn a_disabled_selected_fill_keeps_a_gradient_and_has_no_outline(cx: &mut TestAppContext) {
        use_gradient_primary(cx);
        let primary: Background = cx.update(|cx| cx.theme().tokens.primary.into());
        let controls: [(&str, fn(&Entity<SliderState>, bool) -> AnyElement); 4] = [
            ("checkbox", |_, disabled| {
                Checkbox::new("checkbox")
                    .checked(true)
                    .disabled(disabled)
                    .into_any_element()
            }),
            ("radio", |_, disabled| {
                Radio::new("radio")
                    .checked(true)
                    .disabled(disabled)
                    .into_any_element()
            }),
            ("switch", |_, disabled| {
                Switch::new("switch")
                    .checked(true)
                    .disabled(disabled)
                    .into_any_element()
            }),
            // Without a bar, the tab paints its own fill.
            ("pill tab", |_, disabled| {
                Tab::new()
                    .pill()
                    .label("Tab")
                    .selected(true)
                    .disabled(disabled)
                    .into_any_element()
            }),
        ];
        for (name, build) in controls {
            for disabled in [false, true] {
                let quads = painted(cx, disabled, build);
                let fill = quads
                    .iter()
                    .find(|quad| quad.background.as_solid().is_none())
                    .unwrap_or_else(|| panic!("{name} lost the gradient, disabled: {disabled}"));
                if disabled {
                    assert_eq!(fill.background, primary.opacity(DISABLED_OPACITY), "{name}");
                    assert!(fill.border_color.is_transparent(), "{name}");
                }
            }
        }
    }

    /// The bar's sliding indicator marks the selected tab, so it has to dim with
    /// it and must not vanish.
    #[gpui::test]
    fn a_disabled_selected_tab_keeps_a_dimmed_indicator(cx: &mut TestAppContext) {
        use_gradient_primary(cx);
        let bars: [(&str, fn(&Entity<SliderState>, bool) -> AnyElement); 2] = [
            ("pill", |_, disabled| {
                bar(TabVariant::Pill, disabled).into_any_element()
            }),
            ("underline", |_, disabled| {
                bar(TabVariant::Underline, disabled).into_any_element()
            }),
        ];
        fn bar(variant: TabVariant, disabled: bool) -> TabBar {
            TabBar::new("tabs")
                .with_variant(variant)
                .selected_index(0)
                .child(Tab::new().label("One").disabled(disabled))
                .child(Tab::new().label("Two"))
        }
        let primary: Background = cx.update(|cx| cx.theme().tokens.primary.into());
        for (name, build) in bars {
            let indicator = |disabled, cx: &mut TestAppContext| {
                let mut gradients: Vec<_> = painted(cx, disabled, build)
                    .into_iter()
                    .map(|quad| quad.background)
                    .filter(|background| background.as_solid().is_none())
                    .collect();
                // A rounded fill is painted in several quads of one color.
                gradients.dedup();
                assert_eq!(gradients.len(), 1, "{name}, disabled: {disabled}");
                gradients[0]
            };
            assert_eq!(indicator(false, cx), primary, "{name}");
            assert_eq!(
                indicator(true, cx),
                primary.opacity(DISABLED_OPACITY),
                "{name}"
            );
        }
    }

    #[gpui::test]
    fn a_caller_style_outranks_the_disabled_look(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let quads = painted(cx, true, |_, disabled| {
            Toggle::new("toggle")
                .outline()
                .disabled(disabled)
                .border_color(gpui::red())
                .into_any_element()
        });
        assert!(quads.iter().any(|quad| quad.border_color == gpui::red()));
    }

    /// A field draws its own disabled look, so its row must not fade it again.
    #[gpui::test]
    fn a_disabled_setting_fades_its_field_once(cx: &mut TestAppContext) {
        use_gradient_primary(cx);
        let track = |quads: Vec<Quad>| {
            quads
                .into_iter()
                .map(|quad| quad.background)
                .find(|background| background.as_solid().is_none())
                .expect("the switch paints its track")
        };
        let alone = painted(cx, true, |_, disabled| {
            Switch::new("switch")
                .checked(true)
                .disabled(disabled)
                .into_any_element()
        });
        let in_a_setting = painted(cx, true, |_, disabled| {
            Settings::new("settings")
                .page(
                    SettingPage::new("General").group(
                        SettingGroup::new().item(
                            SettingItem::new(
                                "Auto save",
                                SettingField::switch(|_| true, |_, _| {}),
                            )
                            .disabled(disabled),
                        ),
                    ),
                )
                .into_any_element()
        });
        assert_eq!(track(in_a_setting), track(alone));
    }

    /// Only an [`InputGroupButton`] is told that its group is disabled.
    #[gpui::test]
    fn a_disabled_group_fades_each_addon_child_once(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let fills = |disabled, cx: &mut TestAppContext| {
            painted(cx, disabled, |_, disabled| {
                InputGroup::new("group")
                    .disabled(disabled)
                    .addon(
                        InputGroupAddon::new("addon")
                            .w(px(300.))
                            .child(div().h_4().flex_1().bg(gpui::red()))
                            .child(InputGroupButton::new("button").primary().label("Run"))
                            .child(div().size_4().ml_auto().bg(gpui::blue())),
                    )
                    .into_any_element()
            })
        };
        let enabled = fills(false, cx);
        let disabled = fills(true, cx);
        let primary: Background = cx.update(|cx| cx.theme().tokens.button_primary.into());
        for color in [gpui::red().into(), gpui::blue().into(), primary] {
            let find = |quads: &[Quad], color: Background| {
                quads
                    .iter()
                    .find(|quad| quad.background == color)
                    .unwrap_or_else(|| panic!("nothing is painted in {color:?}"))
                    .bounds
            };
            assert_eq!(
                find(&enabled, color),
                find(&disabled, color.opacity(DISABLED_OPACITY)),
                "being disabled moved a child"
            );
        }
    }

    #[gpui::test]
    fn a_mark_stays_visible_on_a_transparent_background(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            for (background, alpha) in [(gpui::white(), 0.), (gpui::white(), 0.5)] {
                Theme::global_mut(cx).background = background.opacity(alpha);
                assert_eq!(disabled_on_fill(gpui::white(), cx), gpui::white());
                assert_eq!(disabled_on_fill(gpui::black(), cx).a, 1.);
            }
        });
        let thumb = painted(cx, true, |_, disabled| {
            Switch::new("switch").disabled(disabled).into_any_element()
        });
        assert!(
            thumb
                .iter()
                .any(|quad| quad.background == gpui::white().into()),
            "the track shows through the thumb"
        );
    }

    #[gpui::test]
    fn a_disabled_button_on_its_own_fill_fades_its_text(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let color = |disabled, cx: &mut TestAppContext| {
            let quads = painted(cx, disabled, |_, disabled| {
                Button::new("button")
                    .primary()
                    .bg(gpui::green())
                    .disabled(disabled)
                    .child(TextColor)
                    .into_any_element()
            });
            quads
                .iter()
                .find(|quad| quad.bounds.size == gpui::size(px(7.), px(7.)).scale(2.))
                .expect("the text color is painted")
                .background
        };
        assert_eq!(color(true, cx), color(false, cx).opacity(DISABLED_OPACITY));
    }

    /// A square in the color that text would have in its place.
    #[derive(IntoElement)]
    struct TextColor;

    impl gpui::RenderOnce for TextColor {
        fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
            canvas(
                |_, _, _| {},
                |bounds, _, window, _| {
                    let color = window.text_style().color;
                    window.paint_quad(gpui::fill(bounds, color));
                },
            )
            .flex_none()
            .size(px(7.))
        }
    }
}
