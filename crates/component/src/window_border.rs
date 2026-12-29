// From:
// https://github.com/zed-industries/zed/blob/56daba28d40301ee4c05546fadb691d070b7b2b6/crates/gpui/examples/window_shadow.rs
use gpui::{
    AnyElement, App, Bounds, BoxShadow, Corners, CursorStyle, Decorations, Edges, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement, Pixels, Point, RenderOnce,
    ResizeEdge, Size, Styled as _, Tiling, Window, div, point, prelude::FluentBuilder as _, px,
};

use crate::ActiveTheme;

#[cfg(not(target_os = "linux"))]
pub(crate) const SHADOW_SIZE: Pixels = px(0.0);
#[cfg(target_os = "linux")]
pub(crate) const SHADOW_SIZE: Pixels = px(20.0);
const BORDER_SIZE: Pixels = px(1.0);
/// Half-width of the resize hit band on each side of the visible frame (inner border).
const RESIZE_HIT_SIZE: Pixels = px(4.0);

/// The window's current corner radii: the theme's `window.radius`
/// ([`crate::Theme::window_radius`]) for every corner of a client-decorated
/// window that isn't next to a tiled edge, zero otherwise.
///
/// GPUI clips overflowing children to a rectangular content mask, so a non-zero
/// radius only rounds the frame itself. Elements with a background that touch a
/// window corner (the root surface, [`crate::TitleBar`], an application's bottom
/// bar) must round that corner too, for example
/// `div().rounded_bl(radii.bottom_left)`. The default stays square.
pub fn window_corner_radii(window: &Window, cx: &App) -> Corners<Pixels> {
    corner_radii(cx.theme().window_radius, window.window_decorations())
}

fn corner_radii(radius: Pixels, decorations: Decorations) -> Corners<Pixels> {
    let Decorations::Client { tiling } = decorations else {
        return Corners::default();
    };
    let corner = |rounded: bool| if rounded { radius } else { px(0.0) };
    Corners {
        top_left: corner(!tiling.top && !tiling.left),
        top_right: corner(!tiling.top && !tiling.right),
        bottom_left: corner(!tiling.bottom && !tiling.left),
        bottom_right: corner(!tiling.bottom && !tiling.right),
    }
}

/// Create a new window border.
pub fn window_border() -> WindowBorder {
    WindowBorder::new()
}

/// Renders a custom window border and shadow on Linux.
#[derive(IntoElement)]
pub struct WindowBorder {
    shadow_size: Pixels,
    resize_hit_size: Pixels,
    children: Vec<AnyElement>,
}

impl Default for WindowBorder {
    fn default() -> Self {
        Self {
            shadow_size: SHADOW_SIZE,
            resize_hit_size: RESIZE_HIT_SIZE,
            children: Vec::new(),
        }
    }
}

impl WindowBorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the shadow size for typical Linux client-side decorations.
    ///
    /// Default: [`SHADOW_SIZE`]
    pub fn shadow_size(mut self, size: impl Into<Pixels>) -> Self {
        self.shadow_size = size.into();
        self
    }

    /// Set the resize hit band half-width around the visible inner frame edge.
    ///
    /// Default: [`RESIZE_HIT_SIZE`]
    pub fn resize_hit_size(mut self, size: impl Into<Pixels>) -> Self {
        self.resize_hit_size = size.into();
        self
    }
}

/// Per-side inset of the visible frame from the outer window bounds.
fn client_frame_insets(shadow_size: Pixels, tiling: &Tiling) -> Edges<Pixels> {
    let mut insets = Edges::all(shadow_size);
    if tiling.top {
        insets.top = px(0.0);
    }
    if tiling.bottom {
        insets.bottom = px(0.0);
    }
    if tiling.left {
        insets.left = px(0.0);
    }
    if tiling.right {
        insets.right = px(0.0);
    }
    insets
}

/// The width of the window's shadow on each side: zero with server-side
/// decorations and on a tiled side. The frame's 1px border is not included.
pub fn window_paddings(window: &Window) -> Edges<Pixels> {
    let shadow_size = window.client_inset().unwrap_or(SHADOW_SIZE);
    match window.window_decorations() {
        Decorations::Server => Edges::all(px(0.0)),
        Decorations::Client { tiling } => client_frame_insets(shadow_size, &tiling),
    }
}

/// The visible frame, in window coordinates: the window without its shadow,
/// which takes no pointer input, so nothing interactive may be placed there.
pub(crate) fn window_frame_bounds(window: &Window) -> Bounds<Pixels> {
    let paddings = window_paddings(window);
    let viewport = window.viewport_size();
    Bounds::from_corners(
        point(paddings.left, paddings.top),
        point(
            viewport.width - paddings.right,
            viewport.height - paddings.bottom,
        ),
    )
}

/// Whether a popup drawn in the window has to be kept off the window's shadow.
///
/// GPUI's `anchored` only moves a popup that crosses the window's outer edge.
/// Where this is true, place it with [`gpui_base::Positioner`] instead. A layer
/// that extends beyond the window has a surface of its own and stays `anchored`,
/// which lets the platform place it.
pub(crate) fn popup_must_avoid_shadow(extends_beyond_window: bool, window: &Window) -> bool {
    !extends_beyond_window && window_paddings(window) != Edges::all(px(0.0))
}

/// Per-side inset from the window bounds to the visible frame's content area.
///
/// This is [`window_paddings`] plus the frame's own border, which the window
/// wrapper draws on every side it is not tiled against. Allows to lay an element
/// flush against the inside of the window frame.
pub(crate) fn window_content_insets(window: &Window) -> Edges<Pixels> {
    let shadow_size = window.client_inset().unwrap_or(SHADOW_SIZE);
    match window.window_decorations() {
        Decorations::Server => Edges::all(px(0.0)),
        Decorations::Client { tiling } => {
            let mut insets = client_frame_insets(shadow_size, &tiling);
            if !tiling.top {
                insets.top += BORDER_SIZE;
            }
            if !tiling.bottom {
                insets.bottom += BORDER_SIZE;
            }
            if !tiling.left {
                insets.left += BORDER_SIZE;
            }
            if !tiling.right {
                insets.right += BORDER_SIZE;
            }
            insets
        }
    }
}

/// Per-side inset from the window bounds to the part of the window that is
/// fully visible: not under the system bars, a display cutout or the on-screen
/// keyboard ([`Window::fully_visible_bounds`]). Zero on desktop.
pub(crate) fn window_safe_insets(window: &Window) -> Edges<Pixels> {
    let viewport = window.viewport_size();
    let visible = window.fully_visible_bounds();
    Edges {
        top: visible.top(),
        right: viewport.width - visible.right(),
        bottom: viewport.height - visible.bottom(),
        left: visible.left(),
    }
}

impl ParentElement for WindowBorder {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for WindowBorder {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let decorations = window.window_decorations();
        let children = self.children;
        // The shadow is part of the window's surface. Without an input region the
        // whole surface takes the pointer, so a click on the shadow would focus this
        // window instead of reaching the one below it.
        let region = match decorations {
            Decorations::Client { tiling } => input_region(
                window.window_bounds().get_bounds().size,
                client_frame_insets(self.shadow_size, &tiling),
                if window.is_resizable() {
                    self.resize_hit_size
                } else {
                    px(0.0)
                },
            ),
            Decorations::Server => None,
        };
        sync_input_region(region, window, cx);
        if !uses_client_border(decorations) {
            // Keep the same `window-backdrop` id as the client-decorated frame below. The
            // decorations can change at runtime (an app switching to server-side decorations,
            // or a compositor granting a different mode), and without the shared id every
            // element id path in the window would change, dropping all keyed element state.
            return div()
                .id("window-backdrop")
                .size_full()
                .children(children)
                .into_any_element();
        }
        let Decorations::Client { tiling } = decorations else {
            unreachable!("client border requires client decorations");
        };

        // Keep the platform client inset stable. When the window is tiled on all sides we stop drawing
        // shadow padding, but `set_client_inset` must still use the full shadow size. Clearing it
        // makes the first resize after restore double-count the shadow in `compute_outer_size`, and
        // the window jumps larger.
        let platform_inset = self.shadow_size;
        let visual_shadow = if tiling.top && tiling.bottom && tiling.left && tiling.right {
            px(0.0)
        } else {
            self.shadow_size
        };
        let resize_hit_size = self.resize_hit_size;
        window.set_client_inset(platform_inset);
        let radii = window_corner_radii(window, cx);
        // Lets the compositor treat the rounded corners as transparent.
        window.set_client_corner_radii(radii);
        let window_size = window.window_bounds().get_bounds().size;
        let is_window_active = window.is_window_active();
        let border_color = cx.theme().window_border;

        div()
            .id("window-backdrop")
            .bg(gpui::transparent_black())
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .when(!tiling.top, |div| div.pt(visual_shadow))
            .when(!tiling.bottom, |div| div.pb(visual_shadow))
            .when(!tiling.left, |div| div.pl(visual_shadow))
            .when(!tiling.right, |div| div.pr(visual_shadow))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let Decorations::Client { tiling } = window.window_decorations() else {
                    return;
                };
                if !window.is_resizable() {
                    return;
                }
                if tiling.top && tiling.bottom && tiling.left && tiling.right {
                    return;
                }
                let size = window.window_bounds().get_bounds().size;
                let pos = window.mouse_position();
                let insets = client_frame_insets(platform_inset, &tiling);

                match resize_edge(pos, size, insets, &tiling, resize_hit_size) {
                    Some(edge) => {
                        gpui_base::TextSelection::end(window, cx);
                        cx.stop_active_drag(window);
                        cx.stop_propagation();
                        window.start_window_resize(edge);
                    }
                    None => {}
                };
            })
            .size_full()
            .when(!tiling.is_tiled(), |parent| {
                let opacity = if is_window_active { 1.0 } else { 0.7 };
                let insets = client_frame_insets(visual_shadow, &tiling);
                parent.child(frame_shadow(window_size, insets, radii, opacity))
            })
            .child(
                div()
                    .cursor(CursorStyle::default())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .rounded_tl(radii.top_left)
                    .rounded_tr(radii.top_right)
                    .rounded_bl(radii.bottom_left)
                    .rounded_br(radii.bottom_right)
                    .border_color(border_color)
                    .when(!tiling.top, |div| div.border_t(BORDER_SIZE))
                    .when(!tiling.bottom, |div| div.border_b(BORDER_SIZE))
                    .when(!tiling.left, |div| div.border_l(BORDER_SIZE))
                    .when(!tiling.right, |div| div.border_r(BORDER_SIZE))
                    .on_mouse_move(|_e, _, cx| {
                        cx.stop_propagation();
                    })
                    .bg(gpui::transparent_black())
                    .children(children),
            )
            .when(window.is_resizable(), |parent| {
                parent.child(div().absolute().size_full().children(resize_hit_zones(
                    window_size,
                    platform_inset,
                    resize_hit_size,
                    &tiling,
                )))
            })
            .into_any_element()
    }
}

/// The part of the window that takes pointer input: the visible frame, which
/// sits `insets` in from the window's edges, grown by `hit_size` on each side
/// that has a shadow so the resize band outside the frame still works. `None`,
/// the whole window, when no side has a shadow.
fn input_region(
    window_size: Size<Pixels>,
    insets: Edges<Pixels>,
    hit_size: Pixels,
) -> Option<Bounds<Pixels>> {
    if insets == Edges::all(px(0.0)) {
        return None;
    }
    let outer = |inset: Pixels| (inset - hit_size).max(px(0.0));
    Some(Bounds::from_corners(
        point(outer(insets.left), outer(insets.top)),
        point(
            window_size.width - outer(insets.right),
            window_size.height - outer(insets.bottom),
        ),
    ))
}

/// Gives the platform the window's input `region` when it differs from the one
/// last given. A window starts out taking input everywhere, so one that never
/// has a shadow leaves the region to the application.
fn sync_input_region(region: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut App) {
    let applied = window.use_keyed_state("window-input-region", cx, |_, _| None::<Bounds<Pixels>>);
    if *applied.read(cx) == region {
        return;
    }
    applied.update(cx, |applied, _| *applied = region);
    // On Wayland this commits the surface, and with it a pending resize. Deferred
    // effects run once the frame being drawn is presented, so the resize is
    // committed with its own frame and not with the previous one.
    window.defer(cx, move |window, _| {
        window.set_input_region(region.as_ref().map(std::slice::from_ref));
    });
}

/// The frame's drop shadow, cast only around the frame.
///
/// GPUI paints a box shadow under the whole box that casts it, so a shadow
/// cast by the frame itself would show through a translucent window, darkening
/// its content. A box the size of the frame casts the shadow instead, inside
/// clips that cover only the space around the frame.
fn frame_shadow(
    window_size: Size<Pixels>,
    insets: Edges<Pixels>,
    radii: Corners<Pixels>,
    opacity: f32,
) -> AnyElement {
    let frame = frame_bounds(window_size, insets);
    // Laid out in the padded content box, like the resize hit zones.
    let frame_origin = point(insets.left, insets.top);
    let shadows = vec![
        // Keep the effective outer reach below SHADOW_SIZE. GPUI
        // does not grow the paint bounds for blur, so a larger blur
        // or offset would be visibly cut off by the window surface.
        BoxShadow {
            color: Hsla {
                h: 0.,
                s: 0.,
                l: 0.,
                a: 0.18 * opacity,
            },
            // GNOME-style ambient shadow: horizontally centered
            // with only a slight downward bias.
            blur_radius: px(10.),
            spread_radius: px(-1.),
            offset: point(px(0.0), px(2.0)),
            inset: false,
        },
        // The contact layer adds definition without increasing the
        // space between the content and the outer window bounds.
        BoxShadow {
            color: Hsla {
                h: 0.,
                s: 0.,
                l: 0.,
                a: 0.18 * opacity,
            },
            blur_radius: px(3.),
            spread_radius: px(0.),
            offset: point(px(0.0), px(1.0)),
            inset: false,
        },
    ];
    div()
        .absolute()
        .size_full()
        .children(
            shadow_regions(window_size, insets, radii)
                .into_iter()
                .map(|region| {
                    let origin = region.origin - frame_origin;
                    let caster = frame.origin - region.origin;
                    div()
                        .absolute()
                        .left(origin.x)
                        .top(origin.y)
                        .w(region.size.width)
                        .h(region.size.height)
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .left(caster.x)
                                .top(caster.y)
                                .w(frame.size.width)
                                .h(frame.size.height)
                                .rounded_tl(radii.top_left)
                                .rounded_tr(radii.top_right)
                                .rounded_bl(radii.bottom_left)
                                .rounded_br(radii.bottom_right)
                                .shadow(shadows.clone()),
                        )
                }),
        )
        .into_any_element()
}

fn frame_bounds(window_size: Size<Pixels>, insets: Edges<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(insets.left, insets.top),
        point(
            window_size.width - insets.right,
            window_size.height - insets.bottom,
        ),
    )
}

/// The parts of the window, in window coordinates, where the frame's shadow
/// is painted: the bands around the frame, and a square at each rounded corner,
/// which reaches outside the corner's curve. The frame's content covers the
/// rest of each square.
fn shadow_regions(
    window_size: Size<Pixels>,
    insets: Edges<Pixels>,
    radii: Corners<Pixels>,
) -> Vec<Bounds<Pixels>> {
    let frame = frame_bounds(window_size, insets);
    let (left, top, right, bottom) = (frame.left(), frame.top(), frame.right(), frame.bottom());
    let (width, height) = (window_size.width, window_size.height);
    let region = |x, y, w, h| Bounds::new(point(x, y), Size::new(w, h));
    [
        region(px(0.), px(0.), width, top),
        region(px(0.), bottom, width, height - bottom),
        region(px(0.), top, left, bottom - top),
        region(right, top, width - right, bottom - top),
        region(left, top, radii.top_left, radii.top_left),
        region(
            right - radii.top_right,
            top,
            radii.top_right,
            radii.top_right,
        ),
        region(
            left,
            bottom - radii.bottom_left,
            radii.bottom_left,
            radii.bottom_left,
        ),
        region(
            right - radii.bottom_right,
            bottom - radii.bottom_right,
            radii.bottom_right,
            radii.bottom_right,
        ),
    ]
    .into_iter()
    .filter(|region| region.size.width > px(0.) && region.size.height > px(0.))
    .collect()
}

fn uses_client_border(decorations: Decorations) -> bool {
    matches!(decorations, Decorations::Client { .. })
}

fn cursor_style_for_resize_edge(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn corners_round_only_next_to_untiled_edges() {
        use super::corner_radii;
        use gpui::{Corners, Decorations, Tiling, px};

        let radius = px(10.0);
        assert_eq!(
            corner_radii(
                radius,
                Decorations::Client {
                    tiling: Tiling::default()
                }
            ),
            Corners::all(radius)
        );
        let top_tiled = Tiling {
            top: true,
            ..Tiling::default()
        };
        assert_eq!(
            corner_radii(radius, Decorations::Client { tiling: top_tiled }),
            Corners {
                top_left: px(0.0),
                top_right: px(0.0),
                bottom_left: radius,
                bottom_right: radius,
            }
        );
        assert_eq!(
            corner_radii(radius, Decorations::Server),
            Corners::default()
        );
    }

    use super::*;

    #[test]
    fn frame_shadow_stays_out_of_the_frame() {
        // An untiled frame: the only kind that casts the shadow.
        let window = Size::new(px(300.), px(200.));
        let insets = Edges::all(px(20.));
        let frame = frame_bounds(window, insets);
        let area = |size: Size<Pixels>| f32::from(size.width) * f32::from(size.height);

        // Square corners: the regions are exactly the window around the frame.
        let regions = shadow_regions(window, insets, Corners::default());
        assert!(regions.iter().all(|region| !region.intersects(&frame)));
        let covered: f32 = regions.iter().map(|region| area(region.size)).sum();
        assert_eq!(covered, area(window) - area(frame.size));

        // Rounded corners: only the corner squares reach into the frame.
        let radius = px(8.);
        let rounded = shadow_regions(window, insets, Corners::all(radius));
        let inside: Vec<_> = rounded
            .iter()
            .filter(|region| region.intersects(&frame))
            .collect();
        assert_eq!(inside.len(), 4);
        assert!(inside.iter().all(|region| {
            region.size == Size::new(radius, radius) && frame.intersect(region) == **region
        }));
    }

    #[test]
    fn input_region_leaves_out_the_shadow_but_not_the_resize_band() {
        let window = Size::new(px(300.), px(200.));

        let region = input_region(window, Edges::all(px(20.)), px(4.));
        assert_eq!(
            region,
            Some(Bounds::from_corners(
                point(px(16.), px(16.)),
                point(px(284.), px(184.))
            ))
        );

        // A side tiled against the screen has no shadow, so input reaches its edge.
        let top_tiled = Edges {
            top: px(0.),
            ..Edges::all(px(20.))
        };
        let region = input_region(window, top_tiled, px(4.)).unwrap();
        assert_eq!(region.origin, point(px(16.), px(0.)));

        // A window that can't be resized takes input on the frame alone.
        let region = input_region(window, Edges::all(px(20.)), px(0.)).unwrap();
        assert_eq!(region.origin, point(px(20.), px(20.)));

        // Without a shadow on any side the whole window takes input.
        assert_eq!(input_region(window, Edges::all(px(0.)), px(4.)), None);
    }

    #[test]
    fn only_client_decorated_windows_use_the_client_border() {
        assert!(!uses_client_border(Decorations::Server));
        assert!(uses_client_border(Decorations::Client {
            tiling: Tiling::default(),
        }));
    }
}

/// Cursor-only overlay for each resize edge/corner. Resize starts from the backdrop
/// `on_mouse_down` via [`resize_edge`]. `.cursor()` updates immediately on hitbox changes
/// without `window.refresh()` (PR #617).
fn resize_hit_zones(
    window_size: Size<Pixels>,
    shadow_size: Pixels,
    hit_size: Pixels,
    tiling: &Tiling,
) -> Vec<AnyElement> {
    if tiling.top && tiling.bottom && tiling.left && tiling.right {
        return Vec::new();
    }

    let insets = client_frame_insets(shadow_size, tiling);
    let inner_left = insets.left;
    let inner_right = window_size.width - insets.right;
    let inner_top = insets.top;
    let inner_bottom = window_size.height - insets.bottom;
    // Overlay is laid out in the padded content box; convert from window coords.
    let frame_origin = point(insets.left, insets.top);
    let band = hit_size + hit_size;
    let span_x = inner_right - inner_left + band;
    let span_y = inner_bottom - inner_top + band;

    let mut zones: Vec<AnyElement> = Vec::new();

    let mut push_zone = |edge: ResizeEdge, origin: Point<Pixels>, zone_size: Size<Pixels>| {
        let origin = origin - frame_origin;
        zones.push(
            div()
                .absolute()
                .left(origin.x)
                .top(origin.y)
                .w(zone_size.width)
                .h(zone_size.height)
                .cursor(cursor_style_for_resize_edge(edge))
                .into_any_element(),
        );
    };

    if !tiling.top {
        push_zone(
            ResizeEdge::Top,
            point(inner_left - hit_size, inner_top - hit_size),
            Size::new(span_x, band),
        );
    }
    if !tiling.bottom {
        push_zone(
            ResizeEdge::Bottom,
            point(inner_left - hit_size, inner_bottom - hit_size),
            Size::new(span_x, band),
        );
    }
    if !tiling.left {
        push_zone(
            ResizeEdge::Left,
            point(inner_left - hit_size, inner_top - hit_size),
            Size::new(band, span_y),
        );
    }
    if !tiling.right {
        push_zone(
            ResizeEdge::Right,
            point(inner_right - hit_size, inner_top - hit_size),
            Size::new(band, span_y),
        );
    }

    // Corners are pushed after edge strips so hit-testing prefers them over adjacent edges.
    if !tiling.top && !tiling.left {
        push_zone(
            ResizeEdge::TopLeft,
            point(inner_left - hit_size, inner_top - hit_size),
            Size::new(band, band),
        );
    }
    if !tiling.top && !tiling.right {
        push_zone(
            ResizeEdge::TopRight,
            point(inner_right - hit_size, inner_top - hit_size),
            Size::new(band, band),
        );
    }
    if !tiling.bottom && !tiling.left {
        push_zone(
            ResizeEdge::BottomLeft,
            point(inner_left - hit_size, inner_bottom - hit_size),
            Size::new(band, band),
        );
    }
    if !tiling.bottom && !tiling.right {
        push_zone(
            ResizeEdge::BottomRight,
            point(inner_right - hit_size, inner_bottom - hit_size),
            Size::new(band, band),
        );
    }

    zones
}

/// Hit-test resize edges on a narrow band around the visible inner frame, not the full shadow padding.
fn resize_edge(
    pos: Point<Pixels>,
    size: Size<Pixels>,
    insets: Edges<Pixels>,
    tiling: &Tiling,
    hit_size: Pixels,
) -> Option<ResizeEdge> {
    let inner_left = insets.left;
    let inner_right = size.width - insets.right;
    let inner_top = insets.top;
    let inner_bottom = size.height - insets.bottom;

    // Each edge only applies along its corresponding inner-frame segment; it does not extend along the "extension lines" of the shadow padding.
    let on_left = pos.x >= inner_left - hit_size
        && pos.x <= inner_left + hit_size
        && pos.y >= inner_top - hit_size
        && pos.y <= inner_bottom + hit_size;
    let on_right = pos.x >= inner_right - hit_size
        && pos.x <= inner_right + hit_size
        && pos.y >= inner_top - hit_size
        && pos.y <= inner_bottom + hit_size;
    let on_top = pos.y >= inner_top - hit_size
        && pos.y <= inner_top + hit_size
        && pos.x >= inner_left - hit_size
        && pos.x <= inner_right + hit_size;
    let on_bottom = pos.y >= inner_bottom - hit_size
        && pos.y <= inner_bottom + hit_size
        && pos.x >= inner_left - hit_size
        && pos.x <= inner_right + hit_size;

    if !tiling.top && !tiling.left && on_top && on_left {
        return Some(ResizeEdge::TopLeft);
    }
    if !tiling.top && !tiling.right && on_top && on_right {
        return Some(ResizeEdge::TopRight);
    }
    if !tiling.bottom && !tiling.left && on_bottom && on_left {
        return Some(ResizeEdge::BottomLeft);
    }
    if !tiling.bottom && !tiling.right && on_bottom && on_right {
        return Some(ResizeEdge::BottomRight);
    }
    if !tiling.top && on_top {
        return Some(ResizeEdge::Top);
    }
    if !tiling.bottom && on_bottom {
        return Some(ResizeEdge::Bottom);
    }
    if !tiling.left && on_left {
        return Some(ResizeEdge::Left);
    }
    if !tiling.right && on_right {
        return Some(ResizeEdge::Right);
    }
    None
}
