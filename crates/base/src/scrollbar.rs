use std::{cell::Cell, ops::Deref, panic::Location, rc::Rc};

use std::time::Duration;
use web_time::Instant;

use crate::scroll_bounce::{note_taken_scroll, scroll_taken_since, taken_scroll_count};
use crate::{
    AxisExt,
    animation::{ease_in_cubic, ease_out_cubic},
    theme::ActiveTheme as _,
};
use gpui::{
    Anchor, App, Axis, Background, BorderStyle, Bounds, ContentMask, CursorStyle, Edges, Element,
    ElementId, EntityId, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IsZero,
    LayoutId, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Point, Position, ScrollEvent, ScrollHandle, Size, Style, TouchDragEvent, TouchPhase,
    UniformListScrollHandle, Window, fill, point, prelude::FluentBuilder, px, relative, size,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The width of the scrollbar (THUMB_ACTIVE_INSET * 2 + THUMB_ACTIVE_WIDTH)
const WIDTH: Pixels = px(4. * 2. + 8.);
const MIN_THUMB_SIZE: Pixels = px(48.);

const THUMB_WIDTH: Pixels = px(6.);
const THUMB_RADIUS: Pixels = Pixels::ZERO;
const THUMB_INSET: Pixels = px(4.);

const THUMB_ACTIVE_WIDTH: Pixels = px(8.);
const THUMB_ACTIVE_RADIUS: Pixels = Pixels::ZERO;
const THUMB_ACTIVE_INSET: Pixels = px(4.);

/// How long visibility is held after the last activity, when the styled layer
/// projects no [`ScrollbarMotion`] of its own.
///
/// This is a visibility hold rather than motion: without it [`ScrollbarMode::Scrolling`]
/// could never reveal the scrollbar.
const DEFAULT_IDLE: Duration = Duration::from_secs(2);

fn clamp_thumb_radius(radius: Pixels, bounds: Bounds<Pixels>) -> Pixels {
    radius
        .min(bounds.size.width / 2.)
        .min(bounds.size.height / 2.)
}

/// Scrollbar show mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash, Default, JsonSchema)]
pub enum ScrollbarMode {
    /// Show scrollbar when scrolling, will fade out after idle.
    #[default]
    Scrolling,
    /// Show scrollbar on hover.
    Hover,
    /// Always show scrollbar.
    Always,
}

impl ScrollbarMode {
    fn is_hover(&self) -> bool {
        matches!(self, Self::Hover)
    }

    fn is_always(&self) -> bool {
        matches!(self, Self::Always)
    }
}

/// A trait for scroll handles that can get and set offset.
pub trait ScrollbarHandle: 'static {
    /// Bounds of the viewport the scrollbar overlays.
    fn viewport_bounds(&self) -> Bounds<Pixels>;
    /// Get the current offset of the scroll handle.
    fn offset(&self) -> Point<Pixels>;
    /// Set the offset of the scroll handle.
    fn set_offset(&self, offset: Point<Pixels>);
    /// The full size of the content, including padding.
    fn content_size(&self) -> Size<Pixels>;
    /// Called when start dragging the scrollbar thumb.
    fn start_drag(&self) {}
    /// Called when end dragging the scrollbar thumb.
    fn end_drag(&self) {}
}

impl ScrollbarHandle for ScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        self.offset()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.set_offset(offset);
    }

    fn content_size(&self) -> Size<Pixels> {
        (self.max_offset() + self.bounds().size.into()).into()
    }
}

impl ScrollbarHandle for UniformListScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().base_handle.bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        self.0.borrow().base_handle.offset()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.0.borrow_mut().base_handle.set_offset(offset)
    }

    fn content_size(&self) -> Size<Pixels> {
        let base_handle = &self.0.borrow().base_handle;
        (base_handle.max_offset() + base_handle.bounds().size.into()).into()
    }
}

impl ScrollbarHandle for ListState {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        ListState::viewport_bounds(self)
    }

    fn offset(&self) -> Point<Pixels> {
        self.scroll_px_offset_for_scrollbar()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.set_offset_from_scrollbar(offset);
    }

    fn content_size(&self) -> Size<Pixels> {
        self.viewport_bounds().size + self.max_offset_for_scrollbar().into()
    }

    fn start_drag(&self) {
        self.scrollbar_drag_started();
    }

    fn end_drag(&self) {
        self.scrollbar_drag_ended();
    }
}

/// Take the next change of the offset of `handle` as the user's, so that its
/// scrollbar shows for it. A component calls this when a key moves its
/// selection, right before or after it asks for the scroll and the redraw.
#[doc(hidden)]
pub fn reveal_scrollbar(handle: &dyn ScrollbarHandle, window: &Window, cx: &mut App) {
    note_taken_scroll(handle, window, cx);
}

#[doc(hidden)]
#[derive(Debug, Clone)]
struct ScrollbarState(Rc<Cell<ScrollbarStateInner>>);

#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
struct ScrollbarStateInner {
    hovered_axis: Option<Axis>,
    hovered_on_thumb: Option<Axis>,
    dragged_axis: Option<Axis>,
    /// The drag follows a finger, so the mouse says nothing about it.
    dragged_by_touch: bool,
    drag_pos: Point<Pixels>,
    /// The offset seen at the last prepaint; `None` until the first one
    /// adopts the offset the content opens at.
    last_scroll_offset: Option<Point<Pixels>>,
    /// A wheel or touch scroll, or a press on the track, reached the
    /// scrollbar since the last prepaint, so the next change of the offset
    /// is the user's.
    user_scrolled: bool,
    /// How many scrolls areas had taken in the capture phase at the last
    /// prepaint ([`taken_scroll_count`]).
    taken_scrolls: u64,
    /// The viewport of the scrolled content at the last prepaint.
    last_viewport: Bounds<Pixels>,
    last_scroll_time: Option<Instant>,
    // Last update offset
    last_update: Instant,
    drag_update_scheduled: bool,
    drag_update_generation: u64,
    idle_timer_scheduled: bool,
    visibility: VisibilityAnimation,
    vertical_width: WidthAnimation,
    horizontal_width: WidthAnimation,
}

impl Default for ScrollbarState {
    fn default() -> Self {
        let now = Instant::now();
        Self(Rc::new(Cell::new(ScrollbarStateInner {
            hovered_axis: None,
            hovered_on_thumb: None,
            dragged_axis: None,
            dragged_by_touch: false,
            drag_pos: point(px(0.), px(0.)),
            last_scroll_offset: None,
            user_scrolled: false,
            taken_scrolls: 0,
            last_viewport: Bounds::default(),
            last_scroll_time: None,
            last_update: now,
            drag_update_scheduled: false,
            drag_update_generation: 0,
            idle_timer_scheduled: false,
            visibility: VisibilityAnimation::hidden(now),
            vertical_width: WidthAnimation::new(now),
            horizontal_width: WidthAnimation::new(now),
        })))
    }
}

#[derive(Debug, Clone, Copy)]
struct ScalarTransition<T> {
    from: T,
    target: T,
    started_at: Instant,
    duration: Duration,
}

impl<T: Copy + PartialEq> ScalarTransition<T> {
    fn settled(value: T, now: Instant) -> Self {
        Self {
            from: value,
            target: value,
            started_at: now,
            duration: Duration::ZERO,
        }
    }

    fn sample(&self, now: Instant, interpolate: impl FnOnce(T, T, f32) -> T) -> (T, bool) {
        if self.from == self.target || self.duration.is_zero() {
            return (self.target, false);
        }
        let linear = now.saturating_duration_since(self.started_at).as_secs_f32()
            / self.duration.as_secs_f32();
        if linear >= 1.0 {
            (self.target, false)
        } else {
            (
                interpolate(self.from, self.target, linear.clamp(0.0, 1.0)),
                true,
            )
        }
    }

    fn start(&mut self, from: T, target: T, duration: Duration, now: Instant) {
        self.from = from;
        self.target = target;
        self.started_at = now;
        self.duration = duration;
    }

    fn settle(&mut self, target: T, now: Instant) {
        self.start(target, target, Duration::ZERO, now);
    }
}

#[derive(Debug, Clone, Copy)]
struct WidthAnimation {
    transition: ScalarTransition<Pixels>,
    initialized: bool,
}

impl WidthAnimation {
    fn new(now: Instant) -> Self {
        Self {
            transition: ScalarTransition::settled(Pixels::ZERO, now),
            initialized: false,
        }
    }

    fn sample(&self, now: Instant) -> (Pixels, bool) {
        self.transition.sample(now, |from, target, linear| {
            from + (target - from) * ease_out_cubic(linear)
        })
    }

    /// Move toward `target` over `duration`. A zero duration adopts the target
    /// immediately, which is how reduced motion and a motionless theme arrive here.
    fn set_target(&mut self, target: Pixels, duration: Duration, now: Instant) -> (Pixels, bool) {
        if duration.is_zero() || !self.initialized {
            self.transition.settle(target, now);
            self.initialized = true;
        } else if self.transition.target != target {
            let from = self.sample(now).0;
            self.transition.start(from, target, duration, now);
        }
        self.sample(now)
    }
}

/// How a scrollbar becomes visible.
///
/// The styled layer chooses the choreography; Base only plays it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollbarEntrance {
    /// Fade in without moving.
    #[default]
    Fade,
    /// Slide in from the nearest edge while fading.
    SlideAndFade,
}

/// Motion tokens used by [`Scrollbar`].
///
/// Base installs no motion of its own: every transition duration defaults to
/// zero, so visibility and thumb width snap. Product timing belongs to the
/// styled layer, which projects it through [`crate::ScrollbarTheme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarMotion {
    idle: Duration,
    enter: Duration,
    exit: Duration,
    expand: Duration,
    entrance: ScrollbarEntrance,
    thumb_hover_entrance: ScrollbarEntrance,
}

impl Default for ScrollbarMotion {
    fn default() -> Self {
        Self {
            idle: DEFAULT_IDLE,
            enter: Duration::ZERO,
            exit: Duration::ZERO,
            expand: Duration::ZERO,
            entrance: ScrollbarEntrance::Fade,
            thumb_hover_entrance: ScrollbarEntrance::Fade,
        }
    }
}

impl ScrollbarMotion {
    /// How long visibility is held after the last scroll, drag, or hover.
    pub fn with_idle(mut self, idle: Duration) -> Self {
        self.idle = idle;
        self
    }

    /// How long the scrollbar takes to become fully visible.
    pub fn with_enter(mut self, enter: Duration) -> Self {
        self.enter = enter;
        self
    }

    /// How long the scrollbar takes to fade away once the idle hold expires.
    pub fn with_exit(mut self, exit: Duration) -> Self {
        self.exit = exit;
        self
    }

    /// How long the thumb takes to reach a new width.
    pub fn with_expand(mut self, expand: Duration) -> Self {
        self.expand = expand;
        self
    }

    /// Which entrance choreography to play.
    pub fn with_entrance(mut self, entrance: ScrollbarEntrance) -> Self {
        self.entrance = entrance;
        self
    }

    /// Which entrance choreography to play when hover reveals the thumb.
    pub fn with_thumb_hover_entrance(mut self, entrance: ScrollbarEntrance) -> Self {
        self.thumb_hover_entrance = entrance;
        self
    }

    pub fn idle(&self) -> Duration {
        self.idle
    }

    pub fn enter(&self) -> Duration {
        self.enter
    }

    pub fn exit(&self) -> Duration {
        self.exit
    }

    pub fn expand(&self) -> Duration {
        self.expand
    }

    pub fn entrance(&self) -> ScrollbarEntrance {
        self.entrance
    }

    pub fn thumb_hover_entrance(&self) -> ScrollbarEntrance {
        self.thumb_hover_entrance
    }

    fn entrance_for(&self, mode: ScrollbarMode, thumb_hovered: bool) -> ScrollbarEntrance {
        if mode.is_hover() && thumb_hovered {
            self.thumb_hover_entrance
        } else {
            self.entrance
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct VisibilityAnimation {
    opacity: ScalarTransition<f32>,
    position: ScalarTransition<f32>,
    entrance: ScrollbarEntrance,
}

#[derive(Debug, Clone, Copy)]
struct VisibilitySample {
    opacity: f32,
    position: f32,
    running: bool,
}

impl VisibilityAnimation {
    fn hidden(now: Instant) -> Self {
        Self {
            opacity: ScalarTransition::settled(0.0, now),
            position: ScalarTransition::settled(0.0, now),
            entrance: ScrollbarEntrance::Fade,
        }
    }

    fn sample(&self, now: Instant) -> VisibilitySample {
        let entering =
            self.opacity.target > self.opacity.from || self.position.target > self.position.from;
        let (opacity, opacity_running) = self.opacity.sample(now, |from, target, linear| {
            let factor = if entering {
                linear
            } else {
                ease_in_cubic(linear)
            };
            from + (target - from) * factor
        });
        let (position, position_running) = self.position.sample(now, |from, target, linear| {
            let factor = if entering {
                ease_out_cubic(linear)
            } else {
                ease_in_cubic(linear)
            };
            from + (target - from) * factor
        });

        VisibilitySample {
            opacity,
            position,
            running: opacity_running || position_running,
        }
    }

    /// Reverse or start a transition toward `visible`.
    ///
    /// The leg runs for `enter` or `exit` scaled by the distance still to cover,
    /// so an interrupted transition keeps its speed instead of restarting.
    fn set_visible(
        &mut self,
        visible: bool,
        entrance: ScrollbarEntrance,
        enter: Duration,
        exit: Duration,
        now: Instant,
    ) {
        let target = if visible { 1.0 } else { 0.0 };
        let full_duration = if visible { enter } else { exit };
        if full_duration.is_zero() {
            // A motionless policy — reduced motion, an always-visible scrollbar,
            // or a theme that projects no motion — adopts the target outright,
            // even if a transition was in flight when the policy changed.
            self.opacity.settle(target, now);
            self.position.settle(target, now);
            self.entrance = entrance;
            return;
        }
        if self.opacity.target == target
            && self.position.target == target
            && self.entrance == entrance
        {
            return;
        }

        let sample = self.sample(now);
        let from_position = if visible && entrance == ScrollbarEntrance::Fade {
            1.0
        } else {
            sample.position
        };
        let distance = (target - sample.opacity)
            .abs()
            .max((target - from_position).abs());
        let duration = full_duration.mul_f32(distance);
        self.opacity.start(sample.opacity, target, duration, now);
        self.position.start(from_position, target, duration, now);
        self.entrance = entrance;
    }
}

fn visibility_translation(
    axis: Axis,
    placement: ScrollbarPlacement,
    track_width: Pixels,
    progress: f32,
) -> Point<Pixels> {
    let offset = track_width * (1.0 - progress.clamp(0.0, 1.0));
    if axis.is_vertical() {
        if placement.is_left() {
            point(-offset, px(0.))
        } else {
            point(offset, px(0.))
        }
    } else if placement.is_top() {
        point(px(0.), -offset)
    } else {
        point(px(0.), offset)
    }
}

fn wants_visible(
    mode: ScrollbarMode,
    is_hovered: bool,
    is_dragging: bool,
    last_scroll_time: Option<Instant>,
    idle: Duration,
    now: Instant,
) -> bool {
    mode.is_always()
        || is_dragging
        || (mode.is_hover() && is_hovered)
        || last_scroll_time.is_some_and(|last| now.saturating_duration_since(last) < idle)
}

fn tracks_thumb_hover(mode: ScrollbarMode, is_visible: bool) -> bool {
    mode.is_hover() || is_visible
}

fn hover_keeps_visible(mode: ScrollbarMode, is_hovered: bool, is_currently_visible: bool) -> bool {
    is_hovered && (mode.is_hover() || (mode == ScrollbarMode::Scrolling && is_currently_visible))
}

impl Deref for ScrollbarState {
    type Target = Rc<Cell<ScrollbarStateInner>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl ScrollbarState {
    fn notify_drag(
        &self,
        now: Instant,
        interval: Duration,
        view: EntityId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut inner = self.get();
        if inner.drag_update_scheduled {
            return;
        }
        let elapsed = now.saturating_duration_since(inner.last_update);
        if elapsed >= interval {
            self.set(inner.with_last_update(now));
            cx.notify(view);
            return;
        }
        inner.drag_update_scheduled = true;
        self.set(inner);
        let generation = inner.drag_update_generation;
        let delay = interval - elapsed;
        let state = self.clone();
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(delay).await;
                let mut inner = state.get();
                // A release or new drag supersedes the pending trailing update.
                if !inner.drag_update_scheduled || inner.drag_update_generation != generation {
                    return;
                }
                inner.drag_update_scheduled = false;
                inner.last_update = Instant::now();
                state.set(inner);
                cx.update(|_, cx| cx.notify(view)).ok();
            })
            .detach();
    }
}

impl ScrollbarStateInner {
    fn with_drag_pos(&self, axis: Axis, pos: Point<Pixels>) -> Self {
        let mut state = *self;
        if axis.is_vertical() {
            state.drag_pos.y = pos.y;
        } else {
            state.drag_pos.x = pos.x;
        }

        state.dragged_axis = Some(axis);
        state.dragged_by_touch = false;
        state.last_update = Instant::now();
        state.drag_update_scheduled = false;
        state.drag_update_generation = state.drag_update_generation.wrapping_add(1);
        state
    }

    fn with_unset_drag_pos(&self, now: Instant) -> Self {
        let mut state = *self;
        state.dragged_axis = None;
        state.dragged_by_touch = false;
        state.drag_update_scheduled = false;
        state.drag_update_generation = state.drag_update_generation.wrapping_add(1);
        state.last_scroll_time = Some(now);
        state
    }

    fn with_dragged_by_touch(&self) -> Self {
        let mut state = *self;
        state.dragged_by_touch = true;
        state
    }

    fn with_hovered(&self, axis: Option<Axis>, now: Instant) -> Self {
        let mut state = *self;
        state.hovered_axis = axis;
        state.last_scroll_time = Some(now);
        state
    }

    fn with_hovered_on_thumb(&self, axis: Option<Axis>) -> Self {
        let mut state = *self;
        state.hovered_on_thumb = axis;
        if self.is_scrollbar_visible() {
            if axis.is_some() {
                state.last_scroll_time = Some(Instant::now());
            }
        }
        state
    }

    fn with_last_scroll(
        &self,
        last_scroll_offset: Point<Pixels>,
        last_scroll_time: Option<Instant>,
    ) -> Self {
        let mut state = *self;
        state.last_scroll_offset = Some(last_scroll_offset);
        state.last_scroll_time = last_scroll_time;
        state
    }

    fn with_user_scrolled(&self) -> Self {
        let mut state = *self;
        state.user_scrolled = true;
        state
    }

    fn with_last_update(&self, t: Instant) -> Self {
        let mut state = *self;
        state.last_update = t;
        state
    }

    fn with_idle_timer_scheduled(&self, scheduled: bool) -> Self {
        let mut state = *self;
        state.idle_timer_scheduled = scheduled;
        state
    }

    fn is_scrollbar_visible(&self) -> bool {
        self.dragged_axis.is_some() || self.visibility.sample(Instant::now()).opacity > 0.0
    }
}

/// Scrollbar axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarAxis {
    /// Vertical scrollbar.
    Vertical,
    /// Horizontal scrollbar.
    Horizontal,
    /// Show both vertical and horizontal scrollbars.
    Both,
}

/// Where the scrollbars sit in the viewport.
///
/// A single-axis scrollbar uses only the part of the placement for its axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollbarPlacement {
    /// Vertical scrollbar on the right, horizontal scrollbar at the bottom.
    #[default]
    BottomRight,
    /// Vertical scrollbar on the left, horizontal scrollbar at the bottom.
    BottomLeft,
    /// Vertical scrollbar on the right, horizontal scrollbar at the top.
    TopRight,
    /// Vertical scrollbar on the left, horizontal scrollbar at the top.
    TopLeft,
}

impl ScrollbarPlacement {
    /// Return true if the vertical scrollbar is on the left.
    #[inline]
    pub fn is_left(&self) -> bool {
        matches!(self, Self::BottomLeft | Self::TopLeft)
    }

    /// Return true if the horizontal scrollbar is at the top.
    #[inline]
    pub fn is_top(&self) -> bool {
        matches!(self, Self::TopRight | Self::TopLeft)
    }
}

/// Paint-only styles for a scrollbar track.
#[derive(Clone, Default)]
pub struct ScrollbarTrackStyle {
    background: Option<Hsla>,
    border: Option<Hsla>,
    width: Option<Pixels>,
}

impl ScrollbarTrackStyle {
    pub fn bg(mut self, background: Hsla) -> Self {
        self.background = Some(background);
        self
    }

    pub fn border_color(mut self, border: Hsla) -> Self {
        self.border = Some(border);
        self
    }

    pub fn width(mut self, width: impl Into<Pixels>) -> Self {
        self.width = Some(width.into());
        self
    }
}

impl FluentBuilder for ScrollbarTrackStyle {}

/// Paint-only styles for a scrollbar thumb.
#[derive(Clone, Default)]
pub struct ScrollbarThumbStyle {
    background: Option<Background>,
    width: Option<Pixels>,
    inset: Option<Pixels>,
    radius: Option<Pixels>,
    min_length: Option<Pixels>,
}

impl ScrollbarThumbStyle {
    pub fn bg(mut self, background: impl Into<Background>) -> Self {
        self.background = Some(background.into());
        self
    }

    pub fn width(mut self, width: impl Into<Pixels>) -> Self {
        self.width = Some(width.into());
        self
    }

    pub fn inset(mut self, inset: impl Into<Pixels>) -> Self {
        self.inset = Some(inset.into());
        self
    }

    pub fn radius(mut self, radius: impl Into<Pixels>) -> Self {
        self.radius = Some(radius.into());
        self
    }

    pub fn min_length(mut self, min_length: impl Into<Pixels>) -> Self {
        self.min_length = Some(min_length.into());
        self
    }
}

impl FluentBuilder for ScrollbarThumbStyle {}

/// Typed paint styles supported by [`Scrollbar`].
#[derive(Clone, Default)]
pub struct ScrollbarStyles {
    track: ScrollbarTrackStyle,
    track_hover: ScrollbarTrackStyle,
    track_active: ScrollbarTrackStyle,
    thumb: ScrollbarThumbStyle,
    thumb_hover: ScrollbarThumbStyle,
    thumb_active: ScrollbarThumbStyle,
}

impl ScrollbarStyles {
    pub fn track(mut self, build: impl FnOnce(ScrollbarTrackStyle) -> ScrollbarTrackStyle) -> Self {
        self.track = build(self.track);
        self
    }

    pub fn track_hover(
        mut self,
        build: impl FnOnce(ScrollbarTrackStyle) -> ScrollbarTrackStyle,
    ) -> Self {
        self.track_hover = build(self.track_hover);
        self
    }

    pub fn track_active(
        mut self,
        build: impl FnOnce(ScrollbarTrackStyle) -> ScrollbarTrackStyle,
    ) -> Self {
        self.track_active = build(self.track_active);
        self
    }

    pub fn thumb(mut self, build: impl FnOnce(ScrollbarThumbStyle) -> ScrollbarThumbStyle) -> Self {
        self.thumb = build(self.thumb);
        self
    }

    pub fn thumb_hover(
        mut self,
        build: impl FnOnce(ScrollbarThumbStyle) -> ScrollbarThumbStyle,
    ) -> Self {
        self.thumb_hover = build(self.thumb_hover);
        self
    }

    pub fn thumb_active(
        mut self,
        build: impl FnOnce(ScrollbarThumbStyle) -> ScrollbarThumbStyle,
    ) -> Self {
        self.thumb_active = build(self.thumb_active);
        self
    }
}

impl FluentBuilder for ScrollbarStyles {}

impl From<Axis> for ScrollbarAxis {
    fn from(axis: Axis) -> Self {
        match axis {
            Axis::Vertical => Self::Vertical,
            Axis::Horizontal => Self::Horizontal,
        }
    }
}

impl ScrollbarAxis {
    /// Return true if the scrollbar axis is vertical.
    #[inline]
    pub fn is_vertical(&self) -> bool {
        matches!(self, Self::Vertical)
    }

    /// Return true if the scrollbar axis is horizontal.
    #[inline]
    pub fn is_horizontal(&self) -> bool {
        matches!(self, Self::Horizontal)
    }

    /// Return true if the scrollbar axis is both vertical and horizontal.
    #[inline]
    pub fn is_both(&self) -> bool {
        matches!(self, Self::Both)
    }

    /// Return true if the scrollbar has vertical axis.
    #[inline]
    pub fn has_vertical(&self) -> bool {
        matches!(self, Self::Vertical | Self::Both)
    }

    /// Return true if the scrollbar has horizontal axis.
    #[inline]
    pub fn has_horizontal(&self) -> bool {
        matches!(self, Self::Horizontal | Self::Both)
    }

    #[inline]
    fn all(&self) -> Vec<Axis> {
        match self {
            Self::Vertical => vec![Axis::Vertical],
            Self::Horizontal => vec![Axis::Horizontal],
            // This should keep Horizontal first, Vertical is the primary axis
            // if Vertical not need display, then Horizontal will not keep right margin.
            Self::Both => vec![Axis::Horizontal, Axis::Vertical],
        }
    }
}

/// Scrollbar control for scroll-area or a uniform-list.
pub struct Scrollbar {
    pub(crate) id: ElementId,
    axis: ScrollbarAxis,
    placement: ScrollbarPlacement,
    mode: Option<ScrollbarMode>,
    scroll_handle: Rc<dyn ScrollbarHandle>,
    scroll_size: Option<Size<Pixels>>,
    viewport_bounds: Option<Bounds<Pixels>>,
    // Scroll range may use a smaller viewport than the padded track bounds.
    scroll_viewport_size: Option<Size<Pixels>>,
    horizontal_viewport_bounds: Option<Bounds<Pixels>>,
    use_layout_bounds: bool,
    /// Maximum frames per second for scrolling by drag. Default is 120 FPS.
    ///
    /// This is used to limit the update rate of the scrollbar when it is
    /// being dragged for some complex interactions for reducing CPU usage.
    max_fps: usize,
    styles: ScrollbarStyles,
}

impl Scrollbar {
    /// Create a new scrollbar.
    ///
    /// This will have both vertical and horizontal scrollbars.
    #[track_caller]
    pub fn new<H: ScrollbarHandle + Clone>(scroll_handle: &H) -> Self {
        let caller = Location::caller();
        Self {
            id: ElementId::CodeLocation(*caller),
            axis: ScrollbarAxis::Both,
            placement: ScrollbarPlacement::default(),
            mode: None,
            scroll_handle: Rc::new(scroll_handle.clone()),
            max_fps: 120,
            scroll_size: None,
            viewport_bounds: None,
            scroll_viewport_size: None,
            horizontal_viewport_bounds: None,
            use_layout_bounds: false,
            styles: ScrollbarStyles::default(),
        }
    }

    /// Create with horizontal scrollbar.
    #[track_caller]
    pub fn horizontal<H: ScrollbarHandle + Clone>(scroll_handle: &H) -> Self {
        Self::new(scroll_handle).axis(ScrollbarAxis::Horizontal)
    }

    /// Create with vertical scrollbar.
    #[track_caller]
    pub fn vertical<H: ScrollbarHandle + Clone>(scroll_handle: &H) -> Self {
        Self::new(scroll_handle).axis(ScrollbarAxis::Vertical)
    }

    /// Set a specific element id, default is the [`Location::caller`].
    ///
    /// NOTE: In most cases, you don't need to set a specific id for scrollbar.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Editors can exclude a fixed gutter from horizontal scrolling while the
    /// vertical track stays at the outside edge of the full viewport.
    pub(crate) fn horizontal_viewport_bounds(mut self, bounds: Bounds<Pixels>) -> Self {
        self.horizontal_viewport_bounds = Some(bounds);
        self
    }

    /// Set the scrollbar show mode [`ScrollbarMode`].
    ///
    /// If unset, the current application theme projection is used.
    pub fn mode(mut self, mode: ScrollbarMode) -> Self {
        self.mode = Some(mode);
        self
    }

    /// Set a special scroll size of the content area, default is None.
    ///
    /// Default will sync the `content_size` from `scroll_handle`.
    pub fn scroll_size(mut self, scroll_size: Size<Pixels>) -> Self {
        self.scroll_size = Some(scroll_size);
        self
    }

    /// Override the viewport bounds that this scrollbar overlays.
    ///
    /// Most scroll containers should rely on the bounds reported by their
    /// scroll handle. Custom-painted viewports, such as the text editor, can
    /// use this when their visible bounds differ from the handle's layout
    /// bounds.
    pub fn viewport_bounds(mut self, bounds: Bounds<Pixels>) -> Self {
        self.viewport_bounds = Some(bounds);
        self
    }

    pub(crate) fn scroll_viewport_size(mut self, size: Size<Pixels>) -> Self {
        self.scroll_viewport_size = Some(size);
        self
    }

    /// Use the scrollbar element's layout bounds as its viewport.
    ///
    /// This is useful for composite widgets whose scrollbar viewport excludes
    /// fixed headers or columns and is therefore defined by a positioned
    /// overlay container rather than by the underlying scroll handle.
    pub fn viewport_from_layout(mut self) -> Self {
        self.use_layout_bounds = true;
        self
    }

    fn resolved_viewport_bounds(&self, layout_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        self.viewport_bounds.unwrap_or_else(|| {
            if self.use_layout_bounds {
                layout_bounds
            } else {
                self.scroll_handle.viewport_bounds()
            }
        })
    }

    /// Track bounds and extents along `axis` when it is enabled and overflows.
    fn overflowing_axis(
        &self,
        axis: Axis,
        hitbox: Bounds<Pixels>,
        scroll_size: Size<Pixels>,
        scroll_viewport_size: Size<Pixels>,
    ) -> Option<(Bounds<Pixels>, Pixels, Pixels, Pixels)> {
        let enabled = if axis.is_vertical() {
            self.axis.has_vertical()
        } else {
            self.axis.has_horizontal()
        };
        if !enabled {
            return None;
        }
        let (viewport, scroll_area_size, container_size, viewport_size) = if axis.is_vertical() {
            (
                hitbox,
                scroll_size.height,
                hitbox.size.height,
                scroll_viewport_size.height,
            )
        } else {
            let viewport = self.horizontal_viewport_bounds.unwrap_or(hitbox);
            let excluded = hitbox.size.width - viewport.size.width;
            (
                viewport,
                scroll_size.width - excluded,
                viewport.size.width,
                scroll_viewport_size.width - excluded,
            )
        };
        (scroll_area_size > viewport_size).then_some((
            viewport,
            scroll_area_size,
            container_size,
            viewport_size,
        ))
    }

    /// Set scrollbar axis.
    pub fn axis(mut self, axis: impl Into<ScrollbarAxis>) -> Self {
        self.axis = axis.into();
        self
    }

    /// Set the scrollbar placement, default is [`ScrollbarPlacement::BottomRight`].
    ///
    /// When both scrollbars are shown, the horizontal track ends before the
    /// vertical one, on the vertical scrollbar's side.
    pub fn placement(mut self, placement: ScrollbarPlacement) -> Self {
        self.placement = placement;
        self
    }

    pub fn styles(mut self, build: impl FnOnce(ScrollbarStyles) -> ScrollbarStyles) -> Self {
        self.styles = build(self.styles);
        self
    }

    /// Set maximum frames per second for scrolling by drag. Default is 120 FPS.
    ///
    /// If you have very high CPU usage, consider reducing this value to improve performance.
    ///
    /// Available values: 30..120
    #[doc(hidden)]
    pub fn max_fps(mut self, max_fps: usize) -> Self {
        self.max_fps = max_fps.clamp(30, 120);
        self
    }

    // Get the width of the scrollbar.
    #[doc(hidden)]
    pub const fn width() -> Pixels {
        WIDTH
    }

    /// The width of a track this theme gives scrollbars without styles of their own.
    pub(crate) fn themed_track_width(cx: &App) -> Pixels {
        cx.theme().scrollbar.styles().track.width.unwrap_or(WIDTH)
    }

    fn track_width(&self, cx: &App) -> Pixels {
        self.styles
            .track
            .width
            .or(cx.theme().scrollbar.styles().track.width)
            .unwrap_or(WIDTH)
    }

    /// The width the scrollbar takes from the edge it sits on: its track, or
    /// its active thumb where that reaches further.
    pub(crate) fn full_width(&self, cx: &App) -> Pixels {
        let (_, _, _, width, inset, _, _) = self.style_for_active(cx);
        self.track_width(cx).max(inset + width)
    }

    fn resolve_track(
        &self,
        cx: &App,
        state: &ScrollbarTrackStyle,
        global_state: &ScrollbarTrackStyle,
        default_border: Hsla,
    ) -> (Hsla, Hsla) {
        let theme = cx.theme();
        let global = theme.scrollbar.styles();
        (
            state
                .background
                .or(self.styles.track.background)
                .or(global_state.background)
                .or(global.track.background)
                .unwrap_or_else(gpui::transparent_black),
            state
                .border
                .or(self.styles.track.border)
                .or(global_state.border)
                .or(global.track.border)
                .unwrap_or(default_border),
        )
    }

    fn resolve_thumb(
        &self,
        cx: &App,
        state: &ScrollbarThumbStyle,
        global_state: &ScrollbarThumbStyle,
        defaults: ScrollbarThumbStyle,
    ) -> (Background, Pixels, Pixels, Pixels, Pixels) {
        let theme = cx.theme();
        let global = theme.scrollbar.styles();
        (
            state
                .background
                .or(self.styles.thumb.background)
                .or(global_state.background)
                .or(global.thumb.background)
                .unwrap_or_else(|| defaults.background.unwrap()),
            state
                .width
                .or(self.styles.thumb.width)
                .or(global_state.width)
                .or(global.thumb.width)
                .unwrap_or_else(|| defaults.width.unwrap()),
            state
                .inset
                .or(self.styles.thumb.inset)
                .or(global_state.inset)
                .or(global.thumb.inset)
                .unwrap_or_else(|| defaults.inset.unwrap()),
            state
                .radius
                .or(self.styles.thumb.radius)
                .or(global_state.radius)
                .or(global.thumb.radius)
                .unwrap_or_else(|| defaults.radius.unwrap()),
            state
                .min_length
                .or(self.styles.thumb.min_length)
                .or(global_state.min_length)
                .or(global.thumb.min_length)
                .or(defaults.min_length)
                .unwrap_or(MIN_THUMB_SIZE),
        )
    }

    /// The thumb colour a scrollbar falls back to when nothing has overridden
    /// it, taken from the active theme rather than fixed.
    ///
    /// It used to be literal black at these alphas. That reads as an ordinary
    /// grey thumb on a light surface and as very nearly nothing at all on a
    /// dark one, and no palette an application installed could change it:
    /// `Theme` carries `scrollbar` beside `tokens` rather than derived from
    /// them, so a theme swap moved every token except the ones the scrollbar
    /// actually paints with.
    ///
    /// `foreground` is the token that already means "ink on this surface" and
    /// already flips with the appearance, so on a light theme this stays within
    /// a hair of the old constant and on a dark one it becomes visible. An
    /// explicit `ScrollbarStyles` still wins: this is the bottom of the
    /// cascade, not a new top of it.
    fn thumb_default_background(cx: &App, alpha: f32) -> Background {
        cx.theme().tokens.colors.foreground.alpha(alpha).into()
    }

    fn thumb_defaults(
        background: Background,
        width: Pixels,
        inset: Pixels,
        radius: Pixels,
    ) -> ScrollbarThumbStyle {
        ScrollbarThumbStyle {
            background: Some(background),
            width: Some(width),
            inset: Some(inset),
            radius: Some(radius),
            min_length: Some(MIN_THUMB_SIZE),
        }
    }

    fn style_for_active(
        &self,
        cx: &App,
    ) -> (Background, Hsla, Hsla, Pixels, Pixels, Pixels, Pixels) {
        let theme = cx.theme();
        let global = theme.scrollbar.styles();
        let (track, border) = self.resolve_track(
            cx,
            &self.styles.track_active,
            &global.track_active,
            gpui::transparent_black(),
        );
        let (thumb, width, inset, radius, min_length) = self.resolve_thumb(
            cx,
            &self.styles.thumb_active,
            &global.thumb_active,
            Self::thumb_defaults(
                Self::thumb_default_background(cx, 0.55),
                THUMB_ACTIVE_WIDTH,
                THUMB_ACTIVE_INSET,
                THUMB_ACTIVE_RADIUS,
            ),
        );
        (thumb, track, border, width, inset, radius, min_length)
    }

    fn style_for_hovered_thumb(
        &self,
        cx: &App,
    ) -> (Background, Hsla, Hsla, Pixels, Pixels, Pixels, Pixels) {
        let theme = cx.theme();
        let global = theme.scrollbar.styles();
        let (track, border) = self.resolve_track(
            cx,
            &self.styles.track_active,
            &global.track_active,
            gpui::transparent_black(),
        );
        let (thumb, width, inset, radius, min_length) = self.resolve_thumb(
            cx,
            &self.styles.thumb_hover,
            &global.thumb_hover,
            Self::thumb_defaults(
                Self::thumb_default_background(cx, 0.55),
                THUMB_ACTIVE_WIDTH,
                THUMB_ACTIVE_INSET,
                THUMB_ACTIVE_RADIUS,
            ),
        );
        (thumb, track, border, width, inset, radius, min_length)
    }

    fn style_for_hovered_bar(
        &self,
        cx: &App,
    ) -> (Background, Hsla, Hsla, Pixels, Pixels, Pixels, Pixels) {
        let theme = cx.theme();
        let global = theme.scrollbar.styles();
        let (track, border) = self.resolve_track(
            cx,
            &self.styles.track_hover,
            &global.track_hover,
            gpui::transparent_black(),
        );
        let (thumb, width, inset, radius, min_length) = self.resolve_thumb(
            cx,
            &self.styles.thumb,
            &global.thumb,
            Self::thumb_defaults(
                Self::thumb_default_background(cx, 0.35),
                THUMB_WIDTH,
                THUMB_INSET,
                THUMB_RADIUS,
            ),
        );
        (thumb, track, border, width, inset, radius, min_length)
    }

    fn style_for_normal(
        &self,
        cx: &App,
    ) -> (Background, Hsla, Hsla, Pixels, Pixels, Pixels, Pixels) {
        let theme = cx.theme();
        let global = theme.scrollbar.styles();

        let (track, border) = self.resolve_track(
            cx,
            &self.styles.track,
            &global.track,
            gpui::transparent_black(),
        );
        let (thumb, width, inset, radius, min_length) = self.resolve_thumb(
            cx,
            &self.styles.thumb,
            &global.thumb,
            Self::thumb_defaults(
                Self::thumb_default_background(cx, 0.35),
                THUMB_WIDTH,
                THUMB_INSET,
                THUMB_RADIUS,
            ),
        );
        (thumb, track, border, width, inset, radius, min_length)
    }
}

#[doc(hidden)]
pub struct PrepaintState {
    hitbox: Hitbox,
    scrollbar_state: ScrollbarState,
    states: Vec<AxisPrepaintState>,
}

#[doc(hidden)]
pub struct AxisPrepaintState {
    axis: Axis,
    bar_hitbox: Hitbox,
    bounds: Bounds<Pixels>,
    radius: Pixels,
    bg: Hsla,
    border: Hsla,
    thumb_bounds: Bounds<Pixels>,
    // Bounds of thumb to be rendered.
    thumb_fill_bounds: Bounds<Pixels>,
    thumb_bg: Background,
    geometry: ThumbGeometry,
    active_geometry: ThumbGeometry,
    track_width: Pixels,
    visibility_opacity: f32,
    visibility_position: f32,
    visibility_requested: bool,
}

/// The same longitudinal geometry drives painting, track clicks and dragging.
/// `length` excludes the inset, while `travel` excludes the full logical thumb.
#[derive(Clone, Copy)]
struct ThumbGeometry {
    origin: Pixels,
    inset: Pixels,
    length: Pixels,
    travel: Pixels,
    extent: Pixels,
}

impl ThumbGeometry {
    fn new(
        origin: Pixels,
        track_size: Pixels,
        viewport_size: Pixels,
        content: Pixels,
        margin_end: Pixels,
        inset: Pixels,
        min_length: Pixels,
    ) -> Self {
        let track = (track_size - margin_end).max(px(0.));
        let logical_length = (viewport_size / content * track).max(min_length).min(track);
        let inset = inset.clamp(px(0.), logical_length / 2.);
        Self {
            origin,
            inset,
            length: logical_length - inset * 2.,
            travel: track - logical_length,
            extent: content - viewport_size,
        }
    }

    fn start(self, offset: Pixels) -> Pixels {
        self.origin + self.inset + (-offset / self.extent).clamp(0., 1.) * self.travel
    }

    fn offset(self, position: Pixels, grab: Pixels) -> Pixels {
        if self.travel <= px(0.) {
            return px(0.);
        }
        -self.extent * ((position - self.origin - self.inset - grab) / self.travel).clamp(0., 1.)
    }

    fn drag_offset(
        self,
        axis: Axis,
        position: Point<Pixels>,
        grab: Point<Pixels>,
        mut offset: Point<Pixels>,
    ) -> Point<Pixels> {
        if self.travel <= px(0.) {
            return offset;
        }
        if axis.is_vertical() {
            offset.y = self.offset(position.y, grab.y);
        } else {
            offset.x = self.offset(position.x, grab.x);
        }
        offset
    }
}

impl Element for Scrollbar {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<gpui::ElementId> {
        Some(self.id.clone())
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        style.flex_grow = 1.0;
        style.flex_shrink = 1.0;
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();

        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let bounds = self.resolved_viewport_bounds(bounds);
        let hitbox = window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        });

        let state = window
            .use_state(cx, |_, _| ScrollbarState::default())
            .read(cx)
            .clone();

        let now = Instant::now();
        let base_theme = cx.theme();
        let mode = self.mode.unwrap_or(base_theme.scrollbar.mode());
        let motion = base_theme.scrollbar.motion();
        // Always-visible scrollbars skip visibility motion but still animate
        // their activity width. Reduced motion snaps every channel.
        let reduce_motion = cx.reduce_motion();
        let (enter, exit) = if !mode.is_always() && !reduce_motion {
            (motion.enter(), motion.exit())
        } else {
            (Duration::ZERO, Duration::ZERO)
        };
        let expand = if reduce_motion {
            Duration::ZERO
        } else {
            motion.expand()
        };

        let mut scroll_size = self
            .scroll_size
            .unwrap_or_else(|| self.scroll_handle.content_size());
        let scroll_viewport_size = self.scroll_viewport_size.unwrap_or(hitbox.size);

        let mut inner = state.get();
        // An axis that stops overflowing loses its track, and with it the
        // listeners that would end a drag or a hover on it.
        if let Some(axis) = inner.dragged_axis
            && self
                .overflowing_axis(axis, hitbox.bounds, scroll_size, scroll_viewport_size)
                .is_none()
        {
            self.scroll_handle.end_drag();
            inner = inner.with_unset_drag_pos(now);
            // Ending a drag can unfreeze the content size (as `ListState` does).
            scroll_size = self
                .scroll_size
                .unwrap_or_else(|| self.scroll_handle.content_size());
        }
        inner.hovered_axis = inner.hovered_axis.filter(|&axis| {
            self.overflowing_axis(axis, hitbox.bounds, scroll_size, scroll_viewport_size)
                .is_some()
        });
        inner.hovered_on_thumb = inner.hovered_on_thumb.filter(|&axis| {
            self.overflowing_axis(axis, hitbox.bounds, scroll_size, scroll_viewport_size)
                .is_some()
        });

        // Only a scroll the user makes reveals the scrollbar: a wheel or
        // touch scroll, a drag, a press on the track, a key that moves the
        // selection, the caret or the focus. The first frame adopts
        // the offset the content opens at, and the application's own scrolls
        // (`scroll_to_item`, following a growing list, rows measured again)
        // move the thumb without showing it, as AppKit's overlay scrollers do.
        let current_offset = self.scroll_handle.offset();
        // The listener below misses a wheel event that the content took in the
        // capture phase, as `ScrollBounce` and `ScrollableMask` do. They note
        // the viewport they scrolled, as it was laid out when they did: that of
        // the last prepaint, or the current one if the content comes after the
        // scrollbar and has not been laid out in this frame yet.
        let viewport = self.scroll_handle.viewport_bounds();
        let content_scrolled = [inner.last_viewport, viewport]
            .into_iter()
            .any(|viewport| scroll_taken_since(inner.taken_scrolls, viewport, window, cx));
        let by_user = inner.user_scrolled || content_scrolled || inner.dragged_axis.is_some();
        if by_user
            && inner
                .last_scroll_offset
                .is_some_and(|last| last != current_offset)
        {
            inner.last_scroll_time = Some(now);
        }
        inner.last_scroll_offset = Some(current_offset);
        inner.user_scrolled = false;
        inner.taken_scrolls = taken_scroll_count(cx);
        inner.last_viewport = viewport;

        let is_hovered = inner.hovered_axis.is_some() || inner.hovered_on_thumb.is_some();
        let is_dragging = inner.dragged_axis.is_some();
        let is_currently_visible = inner.visibility.sample(now).opacity > 0.0;
        let visible = hover_keeps_visible(mode, is_hovered, is_currently_visible)
            || wants_visible(
                mode,
                is_hovered,
                is_dragging,
                inner.last_scroll_time,
                motion.idle(),
                now,
            );
        inner.visibility.set_visible(
            visible,
            motion.entrance_for(mode, inner.hovered_on_thumb.is_some()),
            enter,
            exit,
            now,
        );
        let visibility = inner.visibility.sample(now);
        if visibility.running {
            window.request_animation_frame();
        }

        // Only a scrollbar that hides has to draw again when the hold ends.
        if !mode.is_always() && !is_hovered && !is_dragging {
            if let Some(last_time) = inner.last_scroll_time {
                let elapsed = now.saturating_duration_since(last_time);
                if elapsed < motion.idle() && !inner.idle_timer_scheduled {
                    inner.idle_timer_scheduled = true;
                    let state = state.clone();
                    let current_view = window.current_view();
                    let next_delay = motion.idle() - elapsed;
                    window
                        .spawn(cx, async move |cx| {
                            cx.background_executor().timer(next_delay).await;
                            state.set(state.get().with_idle_timer_scheduled(false));
                            cx.update(|_, cx| cx.notify(current_view)).ok();
                        })
                        .detach();
                }
            }
        }
        state.set(inner);

        let mut states = vec![];
        // The horizontal track ends before the vertical one only when the
        // vertical scrollbar is actually shown. Reserving its width otherwise
        // leaves a dead gap at the end of a horizontally overflowing area that
        // has nothing to scroll vertically.
        let shows_vertical = self
            .overflowing_axis(
                Axis::Vertical,
                hitbox.bounds,
                scroll_size,
                scroll_viewport_size,
            )
            .is_some();

        for axis in self.axis.all().into_iter() {
            let Some((viewport, scroll_area_size, container_size, scroll_viewport_size)) =
                self.overflowing_axis(axis, hitbox.bounds, scroll_size, scroll_viewport_size)
            else {
                continue;
            };
            let is_vertical = axis.is_vertical();
            let scroll_position = if is_vertical {
                self.scroll_handle.offset().y
            } else {
                self.scroll_handle.offset().x
            };
            let track_width = self.track_width(cx);

            // The horizontal scrollbar is set avoid overlapping with the vertical scrollbar, if the vertical scrollbar is visible.
            let margin = if shows_vertical && !is_vertical {
                track_width
            } else {
                px(0.)
            };

            let bounds = Bounds {
                origin: if is_vertical {
                    if self.placement.is_left() {
                        viewport.origin
                    } else {
                        point(
                            viewport.origin.x + viewport.size.width - track_width,
                            viewport.origin.y,
                        )
                    }
                } else if self.placement.is_top() {
                    viewport.origin
                } else {
                    point(
                        viewport.origin.x,
                        viewport.origin.y + viewport.size.height - track_width,
                    )
                },
                size: gpui::Size {
                    width: if is_vertical {
                        track_width
                    } else {
                        viewport.size.width
                    },
                    height: if is_vertical {
                        viewport.size.height
                    } else {
                        track_width
                    },
                },
            };

            let is_always_to_show = mode.is_always();
            let is_hover_to_show = mode.is_hover();
            let is_hovered_on_bar = state.get().hovered_axis == Some(axis);
            let is_hovered_on_thumb = state.get().hovered_on_thumb == Some(axis);

            let (thumb_bg, bar_bg, bar_border, mut thumb_width, inset, radius, min_length) =
                if state.get().dragged_axis == Some(axis) {
                    self.style_for_active(cx)
                } else if (is_hover_to_show || mode == ScrollbarMode::Scrolling)
                    && (is_hovered_on_bar || is_hovered_on_thumb)
                {
                    if is_hovered_on_thumb {
                        self.style_for_hovered_thumb(cx)
                    } else {
                        self.style_for_hovered_bar(cx)
                    }
                } else if is_always_to_show && (is_hovered_on_bar || is_hovered_on_thumb) {
                    if is_hovered_on_thumb {
                        self.style_for_hovered_thumb(cx)
                    } else {
                        self.style_for_hovered_bar(cx)
                    }
                } else {
                    self.style_for_normal(cx)
                };

            let mut width_animation = if is_vertical {
                state.get().vertical_width
            } else {
                state.get().horizontal_width
            };
            let (animated_width, running) = width_animation.set_target(thumb_width, expand, now);
            let mut updated = state.get();
            if is_vertical {
                updated.vertical_width = width_animation;
            } else {
                updated.horizontal_width = width_animation;
            }
            state.set(updated);
            thumb_width = animated_width;
            if running {
                window.request_animation_frame();
            }

            let origin = if is_vertical {
                bounds.origin.y
            } else {
                bounds.origin.x
            };
            let track_origin = if !is_vertical && self.placement.is_left() {
                origin + margin
            } else {
                origin
            };
            let geometry = ThumbGeometry::new(
                track_origin,
                container_size,
                scroll_viewport_size,
                scroll_area_size,
                margin,
                inset,
                min_length,
            );
            let (_, _, _, _, active_inset, _, active_min_length) = self.style_for_active(cx);
            let active_geometry = ThumbGeometry::new(
                track_origin,
                container_size,
                scroll_viewport_size,
                scroll_area_size,
                margin,
                active_inset,
                active_min_length,
            );
            let thumb_start = geometry.start(scroll_position) - origin;

            let thumb_length = geometry.length;
            let (thumb_anchor, thumb_origin) = if is_vertical {
                if self.placement.is_left() {
                    (Anchor::TopLeft, bounds.origin + point(inset, thumb_start))
                } else {
                    (
                        Anchor::TopRight,
                        bounds.top_right() + point(-inset, thumb_start),
                    )
                }
            } else if self.placement.is_top() {
                (Anchor::TopLeft, bounds.origin + point(thumb_start, inset))
            } else {
                (
                    Anchor::BottomLeft,
                    bounds.bottom_left() + point(thumb_start, -inset),
                )
            };
            let thumb_size = |width: Pixels| {
                if is_vertical {
                    size(width, thumb_length)
                } else {
                    size(thumb_length, width)
                }
            };

            // The clickable area of the thumb
            let thumb_bounds =
                Bounds::from_anchor_and_size(thumb_anchor, thumb_origin, thumb_size(track_width));

            // The actual render area of the thumb
            let thumb_fill_bounds =
                Bounds::from_anchor_and_size(thumb_anchor, thumb_origin, thumb_size(thumb_width));

            let bar_hitbox = window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
            });

            states.push(AxisPrepaintState {
                axis,
                bar_hitbox,
                bounds,
                radius,
                bg: bar_bg,
                border: bar_border,
                thumb_bounds,
                thumb_fill_bounds,
                thumb_bg,
                geometry,
                active_geometry,
                track_width,
                visibility_opacity: visibility.opacity,
                visibility_position: visibility.position,
                visibility_requested: visible,
            })
        }

        PrepaintState {
            hitbox,
            states,
            scrollbar_state: state,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let scrollbar_state = &prepaint.scrollbar_state;
        let theme = cx.theme();
        let mode = self.mode.unwrap_or(theme.scrollbar.mode());
        let view_id = window.current_view();
        let hitbox_bounds = prepaint.hitbox.bounds;
        let is_hover_to_show = mode.is_hover();

        window.with_content_mask(
            Some(ContentMask {
                bounds: hitbox_bounds,
            }),
            |window| {
                for state in prepaint.states.iter() {
                    let axis = state.axis;
                    let mut radius = state.radius;
                    if theme.tokens.radius.md.is_zero() {
                        radius = px(0.);
                    }
                    radius = clamp_thumb_radius(radius, state.thumb_fill_bounds);
                    let thumb_bounds = state.thumb_bounds;
                    let geometry = state.geometry;
                    let active_geometry = state.active_geometry;
                    let is_vertical = axis.is_vertical();
                    let visibility_opacity = state.visibility_opacity;
                    let is_visible = state.visibility_requested || visibility_opacity > 0.0;
                    let translation = visibility_translation(
                        axis,
                        self.placement,
                        state.track_width,
                        state.visibility_position,
                    );
                    let painted_bounds = state.bounds + translation;
                    let painted_thumb_bounds = state.thumb_fill_bounds + translation;
                    let painted_track_bg = state.bg.opacity(visibility_opacity);
                    let painted_border = state.border.opacity(visibility_opacity);
                    let painted_thumb_bg = state.thumb_bg.clone().opacity(visibility_opacity);

                    window.set_cursor_style(CursorStyle::default(), &state.bar_hitbox);

                    let paint = |cx: &mut Window| {
                        cx.paint_quad(fill(painted_bounds, painted_track_bg));

                        cx.paint_quad(PaintQuad {
                            bounds: painted_bounds,
                            corner_radii: (0.).into(),
                            background: gpui::transparent_black().into(),
                            border_widths: if is_vertical {
                                Edges {
                                    top: px(0.),
                                    right: px(0.),
                                    bottom: px(0.),
                                    left: px(0.),
                                }
                            } else {
                                Edges {
                                    top: px(0.),
                                    right: px(0.),
                                    bottom: px(0.),
                                    left: px(0.),
                                }
                            },
                            border_color: painted_border,
                            border_style: BorderStyle::default(),
                        });

                        cx.paint_quad(
                            fill(painted_thumb_bounds, painted_thumb_bg).corner_radii(radius),
                        );
                    };
                    // GPUI Fast keeps the layer bounds to record scroll layers.
                    #[cfg(feature = "gpui-fast")]
                    window.paint_layer(hitbox_bounds, paint);
                    #[cfg(not(feature = "gpui-fast"))]
                    window.paint_layer(paint);

                    window.on_mouse_event({
                        let state = scrollbar_state.clone();
                        let scroll_handle = self.scroll_handle.clone();

                        move |event: &ScrollEvent, phase, _, cx| {
                            if phase.bubble() && hitbox_bounds.contains(&event.position) {
                                // This runs before the content's own handler
                                // has moved the offset, so mark the scroll for
                                // the next prepaint.
                                state.set(state.get().with_user_scrolled());
                                if Some(scroll_handle.offset()) != state.get().last_scroll_offset {
                                    state.set(state.get().with_last_scroll(
                                        scroll_handle.offset(),
                                        Some(Instant::now()),
                                    ));
                                    cx.notify(view_id);
                                }
                            }
                        }
                    });

                    // A thumb follows the finger, unlike content panning. Claim
                    // this touch before the window turns it into wheel deltas.
                    window.on_mouse_event({
                        let state = scrollbar_state.clone();
                        let scroll_handle = self.scroll_handle.clone();
                        let max_fps_duration = Duration::from_secs_f64(1. / self.max_fps as f64);
                        move |event: &TouchDragEvent, phase, window, cx| {
                            if !phase.bubble() {
                                return;
                            }
                            if event.phase == TouchPhase::Started {
                                if !is_visible
                                    || window.default_prevented()
                                    || !thumb_bounds.contains(&event.start_position)
                                {
                                    return;
                                }
                                scroll_handle.start_drag();
                                let drag = state.get().with_drag_pos(
                                    axis,
                                    event.start_position - thumb_bounds.origin,
                                );
                                state.set(drag.with_dragged_by_touch());
                            } else if state.get().dragged_axis != Some(axis) {
                                return;
                            }
                            if event.phase != TouchPhase::Cancelled {
                                scroll_handle.set_offset(active_geometry.drag_offset(
                                    axis,
                                    event.position,
                                    state.get().drag_pos,
                                    scroll_handle.offset(),
                                ));
                            }
                            if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                                scroll_handle.end_drag();
                                state.set(state.get().with_unset_drag_pos(Instant::now()));
                            }
                            window.prevent_default();
                            cx.stop_propagation();
                            if event.phase == TouchPhase::Moved {
                                state.notify_drag(
                                    Instant::now(),
                                    max_fps_duration,
                                    view_id,
                                    window,
                                    cx,
                                );
                            } else {
                                cx.notify(view_id);
                            }
                        }
                    });

                    if is_visible {
                        window.on_mouse_event({
                            // The hitbox rather than the bounds, so that an
                            // element above the bar (a menu, a dialog) keeps
                            // the press.
                            let bar_hitbox = state.bar_hitbox.clone();
                            let state = scrollbar_state.clone();
                            let scroll_handle = self.scroll_handle.clone();

                            move |event: &MouseDownEvent, phase, window, cx| {
                                if phase.bubble()
                                    && event.button == MouseButton::Left
                                    && bar_hitbox.is_hovered(window)
                                {
                                    cx.stop_propagation();

                                    if thumb_bounds.contains(&event.position) {
                                        // click on the thumb bar, set the drag position
                                        let pos = event.position - thumb_bounds.origin;

                                        scroll_handle.start_drag();
                                        state.set(state.get().with_drag_pos(axis, pos));
                                        // Active styling can change the inset or minimum length.
                                        // Keep the original grab point under the pointer on that frame.
                                        scroll_handle.set_offset(active_geometry.drag_offset(
                                            axis,
                                            event.position,
                                            pos,
                                            scroll_handle.offset(),
                                        ));
                                    } else {
                                        // click on the scrollbar, jump to the position
                                        // Set the thumb bar center to the click position
                                        state.set(state.get().with_user_scrolled());
                                        let center =
                                            point(geometry.length / 2., geometry.length / 2.);
                                        scroll_handle.set_offset(geometry.drag_offset(
                                            axis,
                                            event.position,
                                            center,
                                            scroll_handle.offset(),
                                        ));
                                    }

                                    cx.notify(view_id);
                                }
                            }
                        });
                    }

                    window.on_mouse_event({
                        let bar_hitbox = state.bar_hitbox.clone();
                        let scroll_handle = self.scroll_handle.clone();
                        let state = scrollbar_state.clone();
                        let max_fps_duration = Duration::from_secs_f64(1. / self.max_fps as f64);

                        move |event: &MouseMoveEvent, _, window, cx| {
                            let mut notify = false;
                            // Another handler or another window can take the
                            // release, so a move without the button ends the drag.
                            let drag = state.get();
                            if drag.dragged_axis == Some(axis)
                                && !drag.dragged_by_touch
                                && !event.dragging()
                            {
                                scroll_handle.end_drag();
                                state.set(drag.with_unset_drag_pos(Instant::now()));
                                notify = true;
                            }
                            // When is hover to show mode or it was visible,
                            // we need to update the hovered state and increase the last_scroll_time.
                            let need_hover_to_update = is_hover_to_show || is_visible;
                            // Update hovered state for scrollbar
                            let bar_hovered = bar_hitbox.is_hovered(window);
                            if bar_hovered && need_hover_to_update {
                                let hover_changed = state.get().hovered_axis != Some(axis);
                                state.set(state.get().with_hovered(Some(axis), Instant::now()));
                                notify |= hover_changed;
                            } else if state.get().hovered_axis == Some(axis) {
                                state.set(state.get().with_hovered(None, Instant::now()));
                                notify = true;
                            }

                            // Update hovered state for scrollbar thumb
                            if tracks_thumb_hover(mode, is_visible)
                                && bar_hovered
                                && thumb_bounds.contains(&event.position)
                            {
                                if state.get().hovered_on_thumb != Some(axis) {
                                    state.set(state.get().with_hovered_on_thumb(Some(axis)));
                                    notify = true;
                                }
                            } else {
                                if state.get().hovered_on_thumb == Some(axis) {
                                    state.set(state.get().with_hovered_on_thumb(None));
                                    notify = true;
                                }
                            }

                            // Move thumb position on dragging
                            if state.get().dragged_axis == Some(axis) && event.dragging() {
                                // Stop the event propagation to avoid selecting text or other side effects.
                                cx.stop_propagation();

                                let offset = active_geometry.drag_offset(
                                    axis,
                                    event.position,
                                    state.get().drag_pos,
                                    scroll_handle.offset(),
                                );
                                if scroll_handle.offset() != offset {
                                    // Coalesce rendering, never discard the newest pointer position.
                                    scroll_handle.set_offset(offset);
                                    notify = true;
                                }
                                if notify {
                                    state.notify_drag(
                                        Instant::now(),
                                        max_fps_duration,
                                        view_id,
                                        window,
                                        cx,
                                    );
                                }
                                return;
                            }

                            if notify {
                                cx.notify(view_id);
                            }
                        }
                    });

                    window.on_mouse_event({
                        let state = scrollbar_state.clone();
                        let scroll_handle = self.scroll_handle.clone();

                        move |event: &MouseUpEvent, phase, _, cx| {
                            if phase.bubble()
                                && event.button == MouseButton::Left
                                && state.get().dragged_axis == Some(axis)
                            {
                                scroll_handle.set_offset(active_geometry.drag_offset(
                                    axis,
                                    event.position,
                                    state.get().drag_pos,
                                    scroll_handle.offset(),
                                ));
                                scroll_handle.end_drag();
                                state.set(state.get().with_unset_drag_pos(Instant::now()));
                                cx.notify(view_id);
                            }
                        }
                    });
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::{Cell, RefCell};

    use gpui::{
        Context, Entity, InteractiveElement as _, IntoElement as _, ListAlignment, Modifiers,
        MouseButton, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
        TestAppContext, VisualTestContext, div, list,
    };

    use crate::{ScrollBounce, ScrollableMask};

    #[test]
    fn thumb_radius_is_limited_by_its_actual_bounds() {
        let vertical_thumb = Bounds::new(Point::default(), size(px(8.), px(80.)));
        let horizontal_thumb = Bounds::new(Point::default(), size(px(80.), px(6.)));

        assert_eq!(clamp_thumb_radius(px(6.), vertical_thumb), px(4.));
        assert_eq!(clamp_thumb_radius(px(6.), horizontal_thumb), px(3.));
        assert_eq!(
            clamp_thumb_radius(Pixels::ZERO, vertical_thumb),
            Pixels::ZERO
        );
    }

    /// Timing standing in for what a styled layer projects. Base itself ships
    /// none of these; see [`motionless_base_snaps_every_transition`].
    const ENTER: Duration = Duration::from_millis(300);
    const EXIT: Duration = Duration::from_millis(500);
    const EXPAND: Duration = Duration::from_millis(300);

    #[test]
    fn visibility_animation_uses_direction_specific_curves_and_durations() {
        let start = Instant::now();
        let mut animation = VisibilityAnimation::hidden(start);

        animation.set_visible(true, ScrollbarEntrance::SlideAndFade, ENTER, EXIT, start);
        assert_eq!(animation.sample(start).opacity, 0.0);
        let entering = animation.sample(start + ENTER / 2).position;
        assert!(entering > 0.5, "ease-out must advance quickly");
        let entered = animation.sample(start + ENTER);
        assert_eq!(entered.opacity, 1.0);
        assert_eq!(entered.position, 1.0);

        animation.set_visible(
            false,
            ScrollbarEntrance::SlideAndFade,
            ENTER,
            EXIT,
            start + ENTER,
        );
        let exiting = animation.sample(start + ENTER + EXIT / 2).opacity;
        assert!(exiting > 0.5, "ease-in must remain visible early in exit");
        assert_eq!(animation.sample(start + ENTER + EXIT).opacity, 0.0);
    }

    #[test]
    fn entrance_fades_linearly_while_position_eases_out() {
        let start = Instant::now();
        let mut animation = VisibilityAnimation::hidden(start);
        animation.set_visible(true, ScrollbarEntrance::SlideAndFade, ENTER, EXIT, start);

        let halfway = animation.sample(start + ENTER / 2);
        assert!((halfway.opacity - 0.5).abs() < 0.001);
        assert!(halfway.position > halfway.opacity);
    }

    #[test]
    fn fade_entrance_snaps_position_and_animates_opacity() {
        let start = Instant::now();
        let mut animation = VisibilityAnimation::hidden(start);
        animation.set_visible(true, ScrollbarEntrance::Fade, ENTER, EXIT, start);

        let initial = animation.sample(start);
        assert_eq!(initial.opacity, 0.0);
        assert_eq!(initial.position, 1.0);
        let halfway = animation.sample(start + ENTER / 2);
        assert!((halfway.opacity - 0.5).abs() < 0.001);
        assert_eq!(halfway.position, 1.0);
    }

    #[test]
    fn active_visibility_adopts_a_changed_entrance_policy() {
        let start = Instant::now();
        let halfway = start + ENTER / 2;
        let mut animation = VisibilityAnimation::hidden(start);
        animation.set_visible(true, ScrollbarEntrance::SlideAndFade, ENTER, EXIT, start);
        let before = animation.sample(halfway);

        animation.set_visible(true, ScrollbarEntrance::Fade, ENTER, EXIT, halfway);
        let after = animation.sample(halfway);

        assert_eq!(
            after.opacity, before.opacity,
            "policy changes must not flash"
        );
        assert_eq!(after.position, 1.0, "fade entrance must stop stale sliding");
    }

    #[test]
    fn base_ships_no_motion_of_its_own() {
        let motion = ScrollbarMotion::default();
        assert_eq!(motion.enter(), Duration::ZERO);
        assert_eq!(motion.exit(), Duration::ZERO);
        assert_eq!(motion.expand(), Duration::ZERO);
        assert_eq!(motion.entrance(), ScrollbarEntrance::Fade);
        assert_eq!(motion.thumb_hover_entrance(), ScrollbarEntrance::Fade);
        assert_eq!(
            motion.idle(),
            DEFAULT_IDLE,
            "the visibility hold is behavior, not motion, and must stay usable"
        );
    }

    #[test]
    fn hover_mode_slides_only_when_the_thumb_is_hovered() {
        let motion = ScrollbarMotion::default()
            .with_entrance(ScrollbarEntrance::Fade)
            .with_thumb_hover_entrance(ScrollbarEntrance::SlideAndFade);

        assert_eq!(
            motion.entrance_for(ScrollbarMode::Hover, false),
            ScrollbarEntrance::Fade
        );
        assert_eq!(
            motion.entrance_for(ScrollbarMode::Hover, true),
            ScrollbarEntrance::SlideAndFade
        );
        assert_eq!(
            motion.entrance_for(ScrollbarMode::Scrolling, true),
            ScrollbarEntrance::Fade
        );
    }

    #[test]
    fn hidden_scrolling_mode_does_not_track_thumb_hover() {
        assert!(!tracks_thumb_hover(ScrollbarMode::Scrolling, false));
        assert!(tracks_thumb_hover(ScrollbarMode::Scrolling, true));
        assert!(tracks_thumb_hover(ScrollbarMode::Hover, false));
    }

    #[test]
    fn visible_scrolling_mode_stays_visible_while_hovered() {
        assert!(!hover_keeps_visible(ScrollbarMode::Scrolling, true, false));
        assert!(hover_keeps_visible(ScrollbarMode::Scrolling, true, true));
        assert!(hover_keeps_visible(ScrollbarMode::Hover, true, false));
    }

    #[test]
    fn motionless_base_snaps_every_transition() {
        let now = Instant::now();
        let motion = ScrollbarMotion::default();
        let mut visibility = VisibilityAnimation::hidden(now);

        visibility.set_visible(true, motion.entrance(), motion.enter(), motion.exit(), now);
        let shown = visibility.sample(now);
        assert_eq!(shown.opacity, 1.0);
        assert_eq!(shown.position, 1.0);
        assert!(!shown.running, "a motionless theme must request no frames");
        assert_eq!(
            visibility_translation(
                Axis::Vertical,
                ScrollbarPlacement::BottomRight,
                px(16.),
                shown.position
            ),
            Point::default()
        );

        visibility.set_visible(false, motion.entrance(), motion.enter(), motion.exit(), now);
        let hidden = visibility.sample(now);
        assert_eq!(hidden.opacity, 0.0);
        assert_eq!(hidden.position, 0.0);
        assert!(!hidden.running);

        let mut width = WidthAnimation::new(now);
        assert_eq!(
            width.set_target(px(8.), motion.expand(), now),
            (px(8.), false)
        );
    }

    #[test]
    fn a_zero_duration_settles_a_transition_already_in_flight() {
        let start = Instant::now();
        let mut animation = VisibilityAnimation::hidden(start);
        animation.set_visible(true, ScrollbarEntrance::SlideAndFade, ENTER, EXIT, start);

        // Reduced motion turns on midway through the entrance.
        let midway = start + ENTER / 2;
        animation.set_visible(
            true,
            ScrollbarEntrance::SlideAndFade,
            Duration::ZERO,
            Duration::ZERO,
            midway,
        );
        let settled = animation.sample(midway);
        assert_eq!(settled.opacity, 1.0);
        assert_eq!(settled.position, 1.0);
        assert!(!settled.running);
    }

    #[test]
    fn thumb_expansion_animates_in_both_directions() {
        let start = Instant::now();
        let mut animation = WidthAnimation::new(start);
        assert_eq!(animation.set_target(px(6.), EXPAND, start), (px(6.), false));

        let (initial, running) = animation.set_target(px(8.), EXPAND, start);
        assert_eq!(initial, px(6.));
        assert!(running);
        let (expanded_halfway, _) = animation.sample(start + EXPAND / 2);
        assert!(expanded_halfway > px(7.));

        let reversal = start + EXPAND / 2;
        let before = animation.sample(reversal).0;
        let (after_reversal, running) = animation.set_target(px(6.), EXPAND, reversal);
        assert_eq!(after_reversal, before);
        assert!(running);
        assert_eq!(animation.sample(reversal + EXPAND).0, px(6.));
    }

    #[test]
    fn reduced_motion_snaps_thumb_expansion() {
        let now = Instant::now();
        let mut animation = WidthAnimation::new(now);
        assert_eq!(
            animation.set_target(px(8.), Duration::ZERO, now),
            (px(8.), false)
        );
    }

    #[test]
    fn visibility_translation_moves_toward_the_nearest_edge() {
        for (placement, vertical, horizontal) in [
            (ScrollbarPlacement::BottomRight, px(16.), px(16.)),
            (ScrollbarPlacement::BottomLeft, px(-16.), px(16.)),
            (ScrollbarPlacement::TopRight, px(16.), px(-16.)),
            (ScrollbarPlacement::TopLeft, px(-16.), px(-16.)),
        ] {
            assert_eq!(
                visibility_translation(Axis::Vertical, placement, px(16.), 0.0),
                point(vertical, px(0.))
            );
            assert_eq!(
                visibility_translation(Axis::Horizontal, placement, px(16.), 0.0),
                point(px(0.), horizontal)
            );
            assert_eq!(
                visibility_translation(Axis::Vertical, placement, px(16.), 1.0),
                Point::default()
            );
            assert_eq!(
                visibility_translation(Axis::Horizontal, placement, px(16.), 1.0),
                Point::default()
            );
        }
    }

    #[test]
    fn visibility_animation_reverses_from_current_progress() {
        let start = Instant::now();
        let mut animation = VisibilityAnimation::hidden(start);
        animation.set_visible(true, ScrollbarEntrance::SlideAndFade, ENTER, EXIT, start);
        let reversal_time = start + Duration::from_millis(60);
        let before = animation.sample(reversal_time);

        animation.set_visible(
            false,
            ScrollbarEntrance::SlideAndFade,
            ENTER,
            EXIT,
            reversal_time,
        );
        let reversed = animation.sample(reversal_time);
        assert_eq!(reversed.opacity, before.opacity);
        assert_eq!(reversed.position, before.position);
        let after = animation.sample(reversal_time + Duration::from_millis(10));
        assert!(after.opacity < before.opacity);
        assert!(after.position < before.position);
    }

    #[test]
    fn always_hover_drag_and_recent_scroll_request_visibility() {
        let now = Instant::now();
        let idle = DEFAULT_IDLE;
        assert!(wants_visible(
            ScrollbarMode::Always,
            false,
            false,
            None,
            idle,
            now
        ));
        assert!(wants_visible(
            ScrollbarMode::Hover,
            true,
            false,
            None,
            idle,
            now
        ));
        assert!(wants_visible(
            ScrollbarMode::Scrolling,
            false,
            true,
            None,
            idle,
            now
        ));
        assert!(wants_visible(
            ScrollbarMode::Scrolling,
            false,
            false,
            Some(now - idle + Duration::from_millis(1)),
            idle,
            now,
        ));
        assert!(!wants_visible(
            ScrollbarMode::Scrolling,
            false,
            false,
            Some(now - idle),
            idle,
            now,
        ));

        let mut settled = VisibilityAnimation::hidden(now - ENTER);
        settled.set_visible(
            true,
            ScrollbarEntrance::SlideAndFade,
            ENTER,
            EXIT,
            now - ENTER,
        );
        assert!(!settled.sample(now).running, "idle hold must not animate");
    }

    #[test]
    fn leaving_hover_starts_a_fresh_idle_hold() {
        let entered_at = Instant::now();
        let left_at = entered_at + Duration::from_secs(5);
        let state = ScrollbarState::default().get();

        let hovered = state.with_hovered(Some(Axis::Vertical), entered_at);
        assert_eq!(hovered.last_scroll_time, Some(entered_at));
        let left = hovered.with_hovered(None, left_at);
        assert_eq!(left.last_scroll_time, Some(left_at));
        assert!(wants_visible(
            ScrollbarMode::Hover,
            false,
            false,
            left.last_scroll_time,
            DEFAULT_IDLE,
            left_at + DEFAULT_IDLE - Duration::from_millis(1),
        ));
    }

    #[test]
    fn idle_boundary_starts_the_exit_without_a_jump() {
        let activity = Instant::now();
        let exit_start = activity + DEFAULT_IDLE;
        let mut animation = VisibilityAnimation::hidden(activity - ENTER);
        animation.set_visible(true, ScrollbarEntrance::Fade, ENTER, EXIT, activity - ENTER);
        assert!(!wants_visible(
            ScrollbarMode::Scrolling,
            false,
            false,
            Some(activity),
            DEFAULT_IDLE,
            exit_start,
        ));

        animation.set_visible(false, ScrollbarEntrance::Fade, ENTER, EXIT, exit_start);
        let start = animation.sample(exit_start);
        assert_eq!(start.opacity, 1.0);
        assert_eq!(start.position, 1.0);
        assert_eq!(animation.sample(exit_start + EXIT).opacity, 0.0);
    }

    #[derive(Clone)]
    struct TestHandle {
        offset: Rc<Cell<Point<Pixels>>>,
        content_size: Rc<Cell<Size<Pixels>>>,
        drag_starts: Rc<Cell<usize>>,
        drag_ends: Rc<Cell<usize>>,
    }

    impl TestHandle {
        fn new(content_size: Size<Pixels>) -> Self {
            Self {
                offset: Rc::new(Cell::new(Point::default())),
                content_size: Rc::new(Cell::new(content_size)),
                drag_starts: Rc::new(Cell::new(0)),
                drag_ends: Rc::new(Cell::new(0)),
            }
        }
    }

    impl ScrollbarHandle for TestHandle {
        fn viewport_bounds(&self) -> Bounds<Pixels> {
            Bounds::new(Point::default(), size(px(100.), px(100.)))
        }

        fn offset(&self) -> Point<Pixels> {
            self.offset.get()
        }

        fn set_offset(&self, offset: Point<Pixels>) {
            self.offset.set(offset);
        }

        fn content_size(&self) -> Size<Pixels> {
            self.content_size.get()
        }

        fn start_drag(&self) {
            self.drag_starts.set(self.drag_starts.get() + 1);
        }

        fn end_drag(&self) {
            self.drag_ends.set(self.drag_ends.get() + 1);
        }
    }

    struct ScrollbarHarness {
        handle: TestHandle,
        axis: ScrollbarAxis,
        placement: ScrollbarPlacement,
        mode: ScrollbarMode,
        scroll_viewport_size: Option<Size<Pixels>>,
    }

    impl Render for ScrollbarHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            let mut scrollbar = Scrollbar::new(&self.handle)
                .axis(self.axis)
                .placement(self.placement)
                .mode(self.mode);
            if let Some(size) = self.scroll_viewport_size {
                scrollbar = scrollbar.scroll_viewport_size(size);
            }

            div().relative().size(px(100.)).child(scrollbar)
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        axis: ScrollbarAxis,
        mode: ScrollbarMode,
        content_size: Size<Pixels>,
    ) -> (&mut VisualTestContext, TestHandle) {
        harness_with_placement(cx, axis, ScrollbarPlacement::default(), mode, content_size)
    }

    fn harness_with_placement(
        cx: &mut TestAppContext,
        axis: ScrollbarAxis,
        placement: ScrollbarPlacement,
        mode: ScrollbarMode,
        content_size: Size<Pixels>,
    ) -> (&mut VisualTestContext, TestHandle) {
        let handle = TestHandle::new(content_size);
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollbarHarness {
                handle,
                axis,
                placement,
                mode,
                scroll_viewport_size: None,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, handle)
    }

    #[gpui::test]
    fn thumb_drag_reaches_content_end_when_track_includes_padding(cx: &mut TestAppContext) {
        let handle = TestHandle::new(size(px(100.), px(160.)));
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollbarHarness {
                handle,
                axis: ScrollbarAxis::Vertical,
                placement: ScrollbarPlacement::default(),
                mode: ScrollbarMode::Always,
                scroll_viewport_size: Some(size(px(100.), px(80.))),
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.simulate_mouse_down(
            point(px(95.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_move(
            point(px(95.), px(99.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_up(
            point(px(95.), px(99.)),
            MouseButton::Left,
            Modifiers::default(),
        );

        assert_eq!(handle.offset().y, px(-80.));
    }

    #[test]
    fn explicit_viewport_bounds_override_handle_bounds() {
        let expected = Bounds::new(point(px(12.), px(24.)), size(px(240.), px(96.)));
        let scrollbar = Scrollbar::vertical(&TestHandle::new(size(px(240.), px(480.))))
            .viewport_bounds(expected);

        assert_eq!(
            scrollbar.resolved_viewport_bounds(Bounds::default()),
            expected
        );
    }

    #[test]
    fn layout_viewport_uses_current_element_bounds() {
        let expected = Bounds::new(point(px(20.), px(30.)), size(px(180.), px(12.)));
        let scrollbar =
            Scrollbar::horizontal(&TestHandle::new(size(px(600.), px(12.)))).viewport_from_layout();

        assert_eq!(scrollbar.resolved_viewport_bounds(expected), expected);
    }

    #[test]
    fn typed_styles_are_fluent_and_include_geometry() {
        let track = gpui::hsla(0.1, 0.2, 0.3, 1.0);
        let border = gpui::hsla(0.2, 0.3, 0.4, 1.0);
        let thumb = gpui::hsla(0.3, 0.4, 0.5, 1.0);
        let hover = gpui::hsla(0.4, 0.5, 0.6, 1.0);
        let active = gpui::hsla(0.5, 0.6, 0.7, 1.0);
        let scrollbar = Scrollbar::new(&TestHandle::new(Size::default())).styles(|styles| {
            styles
                .track(|style| {
                    style
                        .width(px(14.))
                        .bg(track)
                        .border_color(border)
                        .when(false, |style| style.width(px(99.)))
                })
                .thumb(|style| {
                    style
                        .width(px(7.))
                        .inset(px(3.))
                        .radius(px(3.5))
                        .min_length(px(40.))
                        .bg(thumb)
                })
                .thumb_hover(|style| style.width(px(9.)).bg(hover))
                .thumb_active(|style| style.radius(px(4.5)).bg(active))
        });

        assert_eq!(scrollbar.styles.track.background, Some(track));
        assert_eq!(scrollbar.styles.track.border, Some(border));
        assert_eq!(scrollbar.styles.track.width, Some(px(14.)));
        assert!(scrollbar.styles.thumb.background.is_some());
        assert_eq!(scrollbar.styles.thumb.width, Some(px(7.)));
        assert_eq!(scrollbar.styles.thumb.inset, Some(px(3.)));
        assert_eq!(scrollbar.styles.thumb.radius, Some(px(3.5)));
        assert_eq!(scrollbar.styles.thumb.min_length, Some(px(40.)));
        assert!(scrollbar.styles.thumb_hover.background.is_some());
        assert_eq!(scrollbar.styles.thumb_hover.width, Some(px(9.)));
        assert!(scrollbar.styles.thumb_active.background.is_some());
        assert_eq!(scrollbar.styles.thumb_active.radius, Some(px(4.5)));
    }

    #[gpui::test]
    fn unstyled_thumb_follows_the_theme_rather_than_a_fixed_colour(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let scrollbar = Scrollbar::new(&TestHandle::new(Size::default()));

            let light = gpui::hsla(0., 0., 0.04, 1.0);
            crate::Theme::global_mut(cx).tokens.colors.foreground = light;
            let (on_light, ..) = scrollbar.style_for_normal(cx);

            let dark = gpui::hsla(0., 0., 0.98, 1.0);
            crate::Theme::global_mut(cx).tokens.colors.foreground = dark;
            let (on_dark, ..) = scrollbar.style_for_normal(cx);

            assert_eq!(on_light, Background::from(light.alpha(0.35)));
            assert_eq!(on_dark, Background::from(dark.alpha(0.35)));
            // The point of the change: a thumb that never moved with the
            // palette was invisible on one of the two surfaces.
            assert_ne!(on_light, on_dark);
        });
    }

    #[gpui::test]
    fn a_styled_thumb_still_beats_the_theme_derived_default(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let chosen = gpui::hsla(0.6, 0.5, 0.5, 1.0);
            crate::Theme::global_mut(cx).tokens.colors.foreground = gpui::hsla(0., 0., 0.98, 1.0);

            let scrollbar = Scrollbar::new(&TestHandle::new(Size::default()))
                .styles(|styles| styles.thumb(|style| style.bg(chosen)));
            let (thumb, ..) = scrollbar.style_for_normal(cx);

            assert_eq!(thumb, Background::from(chosen));
        });
    }

    #[gpui::test]
    fn instance_styles_override_theme_scrollbar_defaults(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let theme_track = gpui::hsla(0.1, 0.2, 0.3, 1.0);
            let theme_thumb = gpui::hsla(0.2, 0.3, 0.4, 1.0);
            let instance_thumb = gpui::hsla(0.3, 0.4, 0.5, 1.0);

            crate::Theme::global_mut(cx).scrollbar = crate::ScrollbarTheme::new()
                .with_mode(ScrollbarMode::Always)
                .with_motion(ScrollbarMotion::default())
                .with_styles(
                    ScrollbarStyles::default()
                        .track(|style| style.width(px(13.)).bg(theme_track))
                        .thumb(|style| style.width(px(7.)).bg(theme_thumb)),
                );

            let scrollbar = Scrollbar::new(&TestHandle::new(Size::default()))
                .styles(|styles| styles.thumb(|style| style.bg(instance_thumb)));
            let (thumb, track, _, width, _, _, _) = scrollbar.style_for_normal(cx);

            assert_eq!(thumb, Background::from(instance_thumb));
            assert_eq!(track, theme_track);
            assert_eq!(width, px(7.));
            assert_eq!(cx.theme().scrollbar.styles().track.width, Some(px(13.)));
        });
    }

    #[gpui::test]
    fn the_full_width_is_the_track_or_an_active_thumb_reaching_further(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let scrollbar = Scrollbar::vertical(&TestHandle::new(Size::default()));
            assert_eq!(scrollbar.full_width(cx), Scrollbar::width());

            crate::Theme::global_mut(cx).scrollbar = crate::ScrollbarTheme::new()
                .with_styles(ScrollbarStyles::default().track(|style| style.width(px(24.))));
            assert_eq!(scrollbar.full_width(cx), px(24.));

            crate::Theme::global_mut(cx).scrollbar = crate::ScrollbarTheme::new().with_styles(
                ScrollbarStyles::default().thumb_active(|style| style.width(px(20.)).inset(px(4.))),
            );
            assert_eq!(scrollbar.full_width(cx), px(24.));
        });
    }

    #[gpui::test]
    fn auto_hide_modes_use_a_six_pixel_resting_thumb(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let handle = TestHandle::new(Size::default());
            let scrolling = Scrollbar::new(&handle).mode(ScrollbarMode::Scrolling);
            let always = Scrollbar::new(&handle).mode(ScrollbarMode::Always);

            assert_eq!(scrolling.style_for_normal(cx).3, px(6.));
            assert_eq!(always.style_for_normal(cx).3, px(6.));
        });
    }

    #[gpui::test]
    fn every_mode_expands_only_for_thumb_hover(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let handle = TestHandle::new(Size::default());
            for mode in [
                ScrollbarMode::Scrolling,
                ScrollbarMode::Hover,
                ScrollbarMode::Always,
            ] {
                let scrollbar = Scrollbar::new(&handle).mode(mode);
                assert_eq!(scrollbar.style_for_normal(cx).3, px(6.));
                assert_eq!(scrollbar.style_for_hovered_bar(cx).3, px(6.));
                assert_eq!(scrollbar.style_for_hovered_thumb(cx).3, px(8.));
            }
        });
    }

    #[gpui::test]
    fn vertical_track_click_updates_vertical_offset(cx: &mut TestAppContext) {
        let (cx, vertical) = harness(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarMode::Always,
            size(px(100.), px(500.)),
        );
        cx.simulate_click(point(px(95.), px(80.)), Modifiers::default());
        assert!(vertical.offset().y < px(0.));
        assert_eq!(vertical.offset().x, px(0.));
    }

    #[gpui::test]
    fn horizontal_viewport_excludes_fixed_content_without_changing_scroll_extent(
        cx: &mut TestAppContext,
    ) {
        struct FixedGutterHarness(TestHandle);
        impl Render for FixedGutterHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                div().relative().size(px(100.)).child(
                    Scrollbar::new(&self.0)
                        .mode(ScrollbarMode::Always)
                        .placement(ScrollbarPlacement::BottomLeft)
                        .horizontal_viewport_bounds(Bounds::new(
                            Point::default(),
                            size(px(70.), px(100.)),
                        )),
                )
            }
        }
        let handle = TestHandle::new(size(px(500.), px(500.)));
        let (_, cx) = cx.add_window_view(|_, _| FixedGutterHarness(handle.clone()));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_click(point(px(90.), px(95.)), Modifiers::default());
        assert_eq!(
            handle.offset(),
            Point::default(),
            "fixed gutter must not be a horizontal track"
        );
        cx.simulate_click(point(px(69.), px(95.)), Modifiers::default());
        assert_eq!(
            handle.offset(),
            point(px(-400.), px(0.)),
            "cropping the track must preserve the horizontal range"
        );
        cx.simulate_click(point(px(5.), px(80.)), Modifiers::default());
        assert_eq!(
            handle.offset(),
            point(px(-400.), px(-400.)),
            "vertical range must use the full viewport"
        );
    }

    #[gpui::test]
    fn left_placement_puts_the_vertical_track_and_thumb_on_the_left_edge(cx: &mut TestAppContext) {
        let (cx, handle) = harness_with_placement(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarPlacement::BottomLeft,
            ScrollbarMode::Always,
            size(px(100.), px(500.)),
        );
        cx.simulate_click(point(px(95.), px(80.)), Modifiers::default());
        assert_eq!(handle.offset(), Point::default());

        cx.simulate_mouse_down(
            point(px(14.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(handle.drag_starts.get(), 1);
        assert_eq!(handle.offset(), Point::default());
        cx.simulate_mouse_move(
            point(px(14.), px(46.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(14.), px(46.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(handle.offset(), point(px(0.), px(-200.)));

        cx.simulate_click(point(px(5.), px(80.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(0.), px(-400.)));
    }

    #[gpui::test]
    fn left_placement_starts_the_horizontal_track_after_the_vertical_one(cx: &mut TestAppContext) {
        let (cx, handle) = harness_with_placement(
            cx,
            ScrollbarAxis::Both,
            ScrollbarPlacement::BottomLeft,
            ScrollbarMode::Always,
            size(px(500.), px(500.)),
        );
        cx.simulate_click(point(px(50.), px(95.)), Modifiers::default());
        assert_eq!(handle.drag_starts.get(), 1);
        assert_eq!(handle.offset(), Point::default());

        cx.simulate_click(point(px(99.), px(95.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(-400.), px(0.)));
    }

    #[gpui::test]
    fn top_placement_puts_the_horizontal_track_and_thumb_on_the_top_edge(cx: &mut TestAppContext) {
        let (cx, handle) = harness_with_placement(
            cx,
            ScrollbarAxis::Horizontal,
            ScrollbarPlacement::TopRight,
            ScrollbarMode::Always,
            size(px(500.), px(100.)),
        );
        cx.simulate_click(point(px(80.), px(95.)), Modifiers::default());
        assert_eq!(handle.offset(), Point::default());

        cx.simulate_mouse_down(
            point(px(20.), px(14.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(handle.drag_starts.get(), 1);
        assert_eq!(handle.offset(), Point::default());
        cx.simulate_mouse_move(
            point(px(46.), px(14.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(46.), px(14.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(handle.offset(), point(px(-200.), px(0.)));

        cx.simulate_click(point(px(90.), px(5.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(-400.), px(0.)));
    }

    #[gpui::test]
    fn top_right_placement_ends_the_horizontal_track_before_the_vertical_one(
        cx: &mut TestAppContext,
    ) {
        let (cx, handle) = harness_with_placement(
            cx,
            ScrollbarAxis::Both,
            ScrollbarPlacement::TopRight,
            ScrollbarMode::Always,
            size(px(500.), px(500.)),
        );
        cx.simulate_click(point(px(60.), px(5.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(-400.), px(0.)));

        cx.simulate_click(point(px(95.), px(90.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(-400.), px(-400.)));
        cx.simulate_click(point(px(95.), px(5.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(-400.), px(0.)));
    }

    #[gpui::test]
    fn top_left_placement_starts_the_horizontal_track_after_the_vertical_one(
        cx: &mut TestAppContext,
    ) {
        let (cx, handle) = harness_with_placement(
            cx,
            ScrollbarAxis::Both,
            ScrollbarPlacement::TopLeft,
            ScrollbarMode::Always,
            size(px(500.), px(500.)),
        );
        cx.simulate_click(point(px(50.), px(5.)), Modifiers::default());
        assert_eq!(handle.drag_starts.get(), 1);
        assert_eq!(handle.offset(), Point::default());

        cx.simulate_click(point(px(99.), px(5.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(-400.), px(0.)));

        cx.simulate_click(point(px(5.), px(95.)), Modifiers::default());
        assert_eq!(handle.offset(), point(px(-400.), px(-400.)));
    }

    #[gpui::test]
    fn horizontal_track_click_updates_horizontal_offset(cx: &mut TestAppContext) {
        let (cx, horizontal) = harness(
            cx,
            ScrollbarAxis::Horizontal,
            ScrollbarMode::Always,
            size(px(500.), px(100.)),
        );
        cx.simulate_click(point(px(80.), px(95.)), Modifiers::default());
        assert!(horizontal.offset().x < px(0.));
        assert_eq!(horizontal.offset().y, px(0.));
    }

    #[gpui::test]
    fn no_overflow_has_no_interactive_track(cx: &mut TestAppContext) {
        let (cx, handle) = harness(
            cx,
            ScrollbarAxis::Both,
            ScrollbarMode::Always,
            size(px(100.), px(100.)),
        );
        cx.simulate_click(point(px(95.), px(80.)), Modifiers::default());
        assert_eq!(handle.offset(), Point::default());
    }

    #[gpui::test]
    fn hidden_hover_scrollbar_ignores_track_click(cx: &mut TestAppContext) {
        let (cx, handle) = harness(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarMode::Hover,
            size(px(100.), px(500.)),
        );
        cx.simulate_click(point(px(95.), px(80.)), Modifiers::default());
        assert_eq!(handle.offset(), Point::default());
    }

    #[gpui::test]
    fn hidden_hover_scrollbar_ignores_thumb_drag(cx: &mut TestAppContext) {
        let (cx, handle) = harness(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarMode::Hover,
            size(px(100.), px(500.)),
        );
        cx.simulate_mouse_down(
            point(px(95.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(95.), px(70.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(95.), px(70.)),
            MouseButton::Left,
            Modifiers::default(),
        );

        assert_eq!(handle.drag_starts.get(), 0);
        assert_eq!(handle.drag_ends.get(), 0);
        assert_eq!(handle.offset(), Point::default());
    }

    /// A vertical scrollbar with an occluding element over part of it, as a
    /// menu or dialog would be.
    struct CoveredHarness {
        handle: TestHandle,
        mode: ScrollbarMode,
        cover: Bounds<Pixels>,
    }

    impl Render for CoveredHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            div()
                .relative()
                .size(px(100.))
                .child(
                    Scrollbar::new(&self.handle)
                        .axis(ScrollbarAxis::Vertical)
                        .mode(self.mode),
                )
                .child(
                    div()
                        .absolute()
                        .left(self.cover.left())
                        .top(self.cover.top())
                        .w(self.cover.size.width)
                        .h(self.cover.size.height)
                        .occlude(),
                )
        }
    }

    fn covered_harness(
        cx: &mut TestAppContext,
        mode: ScrollbarMode,
        cover: Bounds<Pixels>,
    ) -> (&mut VisualTestContext, TestHandle) {
        let handle = TestHandle::new(size(px(100.), px(500.)));
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| CoveredHarness {
                handle,
                mode,
                cover,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, handle)
    }

    #[gpui::test]
    fn a_press_on_an_element_over_the_track_is_left_to_it(cx: &mut TestAppContext) {
        let cover = Bounds::new(point(px(50.), px(60.)), size(px(50.), px(40.)));
        let (cx, handle) = covered_harness(cx, ScrollbarMode::Always, cover);
        cx.simulate_click(point(px(95.), px(80.)), Modifiers::default());
        assert_eq!(handle.offset(), Point::default());

        // The track left uncovered still takes a press.
        cx.simulate_click(point(px(95.), px(50.)), Modifiers::default());
        assert!(handle.offset().y < px(0.));
    }

    #[gpui::test]
    fn hovering_an_element_over_a_hover_scrollbar_does_not_reveal_it(cx: &mut TestAppContext) {
        let cover = Bounds::new(point(px(50.), px(0.)), size(px(50.), px(50.)));
        let (cx, handle) = covered_harness(cx, ScrollbarMode::Hover, cover);
        cx.simulate_mouse_move(point(px(95.), px(20.)), None, Modifiers::default());
        cx.run_until_parked();

        // Uncovered, but the bar never showed, so it takes no press.
        cx.simulate_click(point(px(95.), px(80.)), Modifiers::default());
        assert_eq!(handle.offset(), Point::default());
    }

    const SCROLLED: Point<Pixels> = point(px(0.), px(-300.));

    /// Content over a scrolling-mode vertical scrollbar. Like a list, it
    /// draws again when it moves, and with `moves_on_wheel` a wheel scroll
    /// moves it to [`SCROLLED`] (after the scrollbar has seen the event, as
    /// the scrollbar is painted above it).
    struct ScrollingContent {
        handle: TestHandle,
        moves_on_wheel: bool,
    }

    impl Render for ScrollingContent {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
            let handle = self.handle.clone();
            let moves_on_wheel = self.moves_on_wheel;
            div()
                .relative()
                .size(px(100.))
                .on_scroll(cx.listener(move |_, _: &ScrollEvent, _, cx| {
                    if moves_on_wheel {
                        handle.set_offset(SCROLLED);
                        cx.notify();
                    }
                }))
                .child(
                    Scrollbar::new(&self.handle)
                        .axis(ScrollbarAxis::Vertical)
                        .mode(ScrollbarMode::Scrolling),
                )
        }
    }

    fn scrolling_content(
        cx: &mut TestAppContext,
        opens_at: Point<Pixels>,
        moves_on_wheel: bool,
    ) -> (
        &mut VisualTestContext,
        TestHandle,
        gpui::Entity<ScrollingContent>,
    ) {
        let handle = TestHandle::new(size(px(100.), px(500.)));
        handle.set_offset(opens_at);
        let (view, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollingContent {
                handle,
                moves_on_wheel,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, handle, view)
    }

    fn wheel(cx: &mut VisualTestContext) {
        cx.simulate_event(ScrollEvent {
            position: point(px(50.), px(50.)),
            delta: gpui::ScrollDelta::Pixels(SCROLLED),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// The application scrolls the content itself (`scroll_to_item`,
    /// following a growing list, a row measured again) and draws again.
    fn application_scrolls(
        cx: &mut VisualTestContext,
        handle: &TestHandle,
        view: &gpui::Entity<ScrollingContent>,
    ) {
        handle.set_offset(SCROLLED);
        cx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.draw(cx).clear(cx);
        });
    }

    /// Whether the scrollbar takes a press on its track above a thumb at
    /// [`SCROLLED`]: a hidden one in scrolling mode leaves the press, so the
    /// offset stays where it was.
    fn track_takes_a_press(cx: &mut VisualTestContext, handle: &TestHandle) -> bool {
        let before = handle.offset();
        cx.simulate_click(point(px(95.), px(20.)), Modifiers::default());
        handle.offset() != before
    }

    #[gpui::test]
    fn content_that_opens_scrolled_keeps_its_scrollbar_hidden(cx: &mut TestAppContext) {
        let (cx, handle, _) = scrolling_content(cx, SCROLLED, false);

        assert!(!track_takes_a_press(cx, &handle));
    }

    #[gpui::test]
    fn a_scroll_the_application_makes_keeps_the_scrollbar_hidden(cx: &mut TestAppContext) {
        let (cx, handle, view) = scrolling_content(cx, Point::default(), false);

        application_scrolls(cx, &handle, &view);

        assert!(!track_takes_a_press(cx, &handle));
    }

    #[gpui::test]
    fn a_wheel_scroll_reveals_the_scrollbar(cx: &mut TestAppContext) {
        let (cx, handle, _) = scrolling_content(cx, Point::default(), true);

        wheel(cx);

        assert!(track_takes_a_press(cx, &handle));
    }

    #[gpui::test]
    fn a_scroll_from_the_keyboard_reveals_the_scrollbar(cx: &mut TestAppContext) {
        let (cx, handle, view) = scrolling_content(cx, Point::default(), false);

        // The content moves for a key, as a list moving its selection does.
        cx.update(|window, cx| reveal_scrollbar(&handle, window, cx));
        application_scrolls(cx, &handle, &view);

        assert!(track_takes_a_press(cx, &handle));
    }

    /// Content that takes the wheel in the capture phase, so the scrollbar's
    /// own listener never sees it. With `strip` the scrollbar is laid out in
    /// a strip beside the content, away from the pointer.
    struct CapturedContent {
        handle: gpui::ScrollHandle,
        masked: bool,
        strip: bool,
    }

    impl Render for CapturedContent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            let scrollbar = Scrollbar::new(&self.handle)
                .axis(ScrollbarAxis::Vertical)
                .mode(ScrollbarMode::Scrolling)
                .viewport_from_layout();
            let content = div()
                .id("content")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.handle)
                .child(div().h(px(500.)).w_full());
            div()
                .relative()
                .size(px(100.))
                .map(|this| {
                    if self.masked {
                        this.child(content)
                            .child(ScrollableMask::new(Axis::Vertical, &self.handle))
                    } else {
                        this.child(ScrollBounce::new("bounce", &self.handle, content))
                    }
                })
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .map(|this| match self.strip {
                            true => this.w(Scrollbar::width()),
                            false => this.left_0(),
                        })
                        .child(scrollbar),
                )
        }
    }

    #[gpui::test]
    fn a_wheel_scroll_the_content_captures_reveals_the_scrollbar(cx: &mut TestAppContext) {
        for (masked, strip) in [(false, false), (false, true), (true, false), (true, true)] {
            let handle = gpui::ScrollHandle::new();
            let (view, cx) = cx.add_window_view({
                let handle = handle.clone();
                move |_, _| CapturedContent {
                    handle,
                    masked,
                    strip,
                }
            });
            let draw = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| window.draw(cx).clear(cx));
            };
            let track_takes_a_press = |cx: &mut VisualTestContext| {
                let before = handle.offset();
                cx.simulate_click(point(px(95.), px(90.)), Modifiers::default());
                handle.offset() != before
            };
            draw(cx);
            draw(cx);

            // The application scrolls: the scrollbar stays hidden.
            handle.set_offset(point(px(0.), px(-20.)));
            view.update(cx, |_, cx| cx.notify());
            draw(cx);
            assert!(!track_takes_a_press(cx), "masked {masked}, strip {strip}");

            wheel(cx);
            assert!(handle.offset().y < px(-20.));
            assert!(track_takes_a_press(cx), "masked {masked}, strip {strip}");
        }
    }

    /// A page and a viewport inside it, each in a [`ScrollBounce`], which
    /// takes the wheel in the capture phase and stops the event there.
    struct NestedViewports {
        page: ScrollHandle,
        inner: ScrollHandle,
        bar: InnerBar,
        /// An element that takes the pointer, as a dialog does, is on top.
        covered: bool,
    }

    /// Where the scrollbar of the inner viewport is.
    #[derive(Clone, Copy, Debug)]
    enum InnerBar {
        AfterBounce,
        BeforeBounce,
        InBounce,
    }

    const PAGE_THUMB: Hsla = gpui::red();
    const INNER_THUMB: Hsla = gpui::blue();

    impl Render for NestedViewports {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            let bar = |handle: &ScrollHandle, id: &'static str, color: Hsla| {
                Scrollbar::vertical(handle)
                    .id(id)
                    .mode(ScrollbarMode::Scrolling)
                    .styles(|styles| styles.thumb(|thumb| thumb.bg(color)))
            };
            let inner_bar = bar(&self.inner, "inner-bar", INNER_THUMB);
            let viewport = div()
                .id("inner")
                .size(px(100.))
                .overflow_y_scroll()
                .track_scroll(&self.inner)
                .child(div().h(px(400.)));
            let bounce =
                |child: gpui::AnyElement| ScrollBounce::new("inner-bounce", &self.inner, child);
            let inner = div().relative().size(px(100.)).map(|this| match self.bar {
                InnerBar::AfterBounce => this
                    .child(bounce(viewport.into_any_element()))
                    .child(inner_bar),
                InnerBar::BeforeBounce => this
                    .child(inner_bar)
                    .child(bounce(viewport.into_any_element())),
                InnerBar::InBounce => this.child(bounce(
                    div()
                        .size(px(100.))
                        .child(viewport)
                        .child(inner_bar)
                        .into_any_element(),
                )),
            });
            div()
                .relative()
                .size(px(200.))
                .child(ScrollBounce::new(
                    "page-bounce",
                    &self.page,
                    div()
                        .id("page")
                        .size(px(200.))
                        .overflow_y_scroll()
                        .track_scroll(&self.page)
                        .child(inner)
                        .child(div().h(px(600.))),
                ))
                .child(bar(&self.page, "page-bar", PAGE_THUMB))
                .when(self.covered, |this| {
                    this.child(div().absolute().inset_0().occlude())
                })
        }
    }

    fn nested_viewports(
        cx: &mut TestAppContext,
        bar: InnerBar,
    ) -> (&mut VisualTestContext, Entity<NestedViewports>) {
        let (view, cx) = cx.add_window_view(|_, _| NestedViewports {
            page: ScrollHandle::new(),
            inner: ScrollHandle::new(),
            bar,
            covered: false,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, view)
    }

    fn wheel_lines(cx: &mut VisualTestContext, lines: f32) {
        cx.simulate_event(ScrollEvent {
            position: point(px(50.), px(50.)),
            delta: gpui::ScrollDelta::Lines(point(0., lines)),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn paints(cx: &mut VisualTestContext, thumb: Hsla) -> bool {
        cx.update(|window, _| {
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.background == thumb.into())
        })
    }

    #[gpui::test]
    fn a_wheel_scroll_taken_before_the_scrollbar_reveals_only_what_moved(cx: &mut TestAppContext) {
        for bar in [
            InnerBar::AfterBounce,
            InnerBar::BeforeBounce,
            InnerBar::InBounce,
        ] {
            let (cx, view) = nested_viewports(cx, bar);
            let (page, inner) =
                view.read_with(cx, |view, _| (view.page.clone(), view.inner.clone()));

            // The page moves the inner viewport, which a scrollbar laid out
            // before the viewport learns one frame late.
            page.set_offset(point(px(0.), px(-5.)));
            // The update draws one frame; a second one would hide the lag.
            view.update(cx, |_, cx| cx.notify());
            assert!(!paints(cx, PAGE_THUMB), "{bar:?}");

            // The application scrolls the page in the frame in which the user
            // scrolls the viewport inside it.
            page.set_offset(point(px(0.), px(-8.)));
            wheel_lines(cx, -2.);
            assert!(inner.offset().y < px(0.));
            assert!(paints(cx, INNER_THUMB), "{bar:?}");
            assert!(!paints(cx, PAGE_THUMB), "{bar:?}");

            // At its end the inner viewport leaves the wheel to the page.
            wheel_lines(cx, -100.);
            assert!(!paints(cx, PAGE_THUMB), "{bar:?}");
            wheel_lines(cx, -1.);
            assert!(page.offset().y < px(-8.));
            assert!(paints(cx, PAGE_THUMB), "{bar:?}");
        }
    }

    #[gpui::test]
    fn a_viewport_under_another_element_keeps_its_scrollbar_hidden(cx: &mut TestAppContext) {
        let (cx, view) = nested_viewports(cx, InnerBar::AfterBounce);
        view.update(cx, |view, cx| {
            view.covered = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        wheel_lines(cx, -2.);

        assert!(!paints(cx, INNER_THUMB));
        assert!(!paints(cx, PAGE_THUMB));
    }

    #[gpui::test]
    fn a_scroll_the_application_makes_after_a_taken_wheel_stays_hidden(cx: &mut TestAppContext) {
        let (cx, view) = nested_viewports(cx, InnerBar::AfterBounce);
        let (page, inner) = view.read_with(cx, |view, _| (view.page.clone(), view.inner.clone()));
        for handle in [&page, &inner] {
            handle.set_offset(point(px(0.), -handle.max_offset().y));
        }
        view.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Both are at their ends: the wheel stretches an edge where the
        // platform bounces, and scrolls neither.
        cx.simulate_event(ScrollEvent {
            position: point(px(50.), px(50.)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-50.))),
            ..Default::default()
        });
        for handle in [&page, &inner] {
            handle.set_offset(point(px(0.), px(-40.)));
        }
        view.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(!paints(cx, INNER_THUMB));
        assert!(!paints(cx, PAGE_THUMB));
    }

    #[gpui::test]
    fn wheel_scrolls_two_areas_take_in_one_frame_reveal_both_scrollbars(cx: &mut TestAppContext) {
        let (cx, view) = nested_viewports(cx, InnerBar::AfterBounce);
        let (page, inner) = view.read_with(cx, |view, _| (view.page.clone(), view.inner.clone()));

        // The inner viewport reaches its end and the page goes on.
        cx.update(|window, cx| {
            for lines in [-100., -1.] {
                let event = ScrollEvent {
                    position: point(px(50.), px(50.)),
                    delta: gpui::ScrollDelta::Lines(point(0., lines)),
                    ..Default::default()
                };
                window.dispatch_event(gpui::PlatformInput::Scroll(event), cx);
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert_eq!(inner.offset().y, -inner.max_offset().y);
        assert!(page.offset().y < px(0.));
        assert!(paints(cx, INNER_THUMB));
        assert!(paints(cx, PAGE_THUMB));
    }

    #[gpui::test]
    fn a_wheel_scroll_in_one_window_keeps_the_scrollbar_of_another_hidden(cx: &mut TestAppContext) {
        let (first, view) = nested_viewports(cx, InnerBar::AfterBounce);
        let inner = view.read_with(first, |view, _| view.inner.clone());
        let mut first = first.clone();
        let (second, _) = nested_viewports(cx, InnerBar::AfterBounce);

        // The same viewport in both: the user scrolls it in the second one,
        // and the application in the first.
        wheel_lines(second, -2.);
        inner.set_offset(point(px(0.), px(-40.)));
        view.update(&mut first, |_, cx| cx.notify());

        assert!(paints(second, INNER_THUMB));
        assert!(!paints(&mut first, INNER_THUMB));
    }

    #[gpui::test]
    fn a_sideways_scroll_a_mask_takes_reveals_the_scrollbar(cx: &mut TestAppContext) {
        struct Strip(ScrollHandle);
        impl Render for Strip {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                div()
                    .relative()
                    .size(px(100.))
                    .child(
                        div()
                            .id("strip")
                            .size_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.0)
                            .child(div().w(px(400.)).h(px(20.))),
                    )
                    .child(ScrollableMask::new(Axis::Horizontal, &self.0))
                    .child(
                        Scrollbar::horizontal(&self.0)
                            .mode(ScrollbarMode::Scrolling)
                            .styles(|styles| styles.thumb(|thumb| thumb.bg(INNER_THUMB))),
                    )
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Strip(ScrollHandle::new()));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(!paints(cx, INNER_THUMB));

        cx.simulate_event(ScrollEvent {
            position: point(px(50.), px(50.)),
            delta: gpui::ScrollDelta::Pixels(point(px(-30.), px(0.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(paints(cx, INNER_THUMB));
    }

    #[gpui::test]
    fn a_wheel_scroll_that_moves_nothing_leaves_the_next_scroll_to_the_application(
        cx: &mut TestAppContext,
    ) {
        // At its end already, the content takes the wheel without moving.
        let (cx, handle, view) = scrolling_content(cx, Point::default(), false);
        wheel(cx);

        application_scrolls(cx, &handle, &view);

        assert!(!track_takes_a_press(cx, &handle));
    }

    #[gpui::test]
    fn hovering_reveals_scrollbar_for_track_interaction(cx: &mut TestAppContext) {
        let (cx, handle) = harness(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarMode::Hover,
            size(px(100.), px(500.)),
        );
        // Base ships no motion, so the reveal is immediate.
        cx.simulate_mouse_move(point(px(95.), px(50.)), None, Modifiers::default());
        cx.run_until_parked();

        cx.simulate_click(point(px(95.), px(80.)), Modifiers::default());
        assert!(handle.offset().y < px(0.));
    }

    #[gpui::test]
    fn drag_notifications_are_throttled_and_deliver_the_latest_offset(cx: &mut TestAppContext) {
        let handle = TestHandle::new(size(px(100.), px(1000.)));
        let (view, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollbarHarness {
                handle,
                axis: ScrollbarAxis::Vertical,
                placement: ScrollbarPlacement::default(),
                mode: ScrollbarMode::Always,
                scroll_viewport_size: None,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = cx.update(|_, cx| {
            let observed = observed.clone();
            let handle = handle.clone();
            cx.observe(&view, move |_, _| {
                observed.borrow_mut().push(handle.offset().y)
            })
        });
        let state = ScrollbarState::default();
        let now = Instant::now();
        let interval = Duration::from_secs_f64(1. / 30.);
        let mut inner = state.get().with_drag_pos(Axis::Vertical, Point::default());
        inner.last_update = now;
        state.set(inner);
        let update = |offset, elapsed, cx: &mut VisualTestContext| {
            handle.set_offset(point(px(0.), px(offset)));
            cx.update(|window, cx| {
                state.notify_drag(now + elapsed, interval, view.entity_id(), window, cx)
            });
            cx.run_until_parked();
        };
        update(-10., Duration::ZERO, cx);
        cx.executor().advance_clock(Duration::from_millis(16));
        update(-20., Duration::from_millis(16), cx);
        update(-30., Duration::from_millis(16), cx);
        // Rendering at 120 Hz must not bypass the configured 30 Hz timer.
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
        assert!(observed.borrow().is_empty());
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        assert!(observed.borrow().is_empty());
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        assert_eq!(
            *observed.borrow(),
            vec![px(-30.)],
            "one trailing notification must see the newest offset even when movement stops"
        );

        // A second burst gets its own interval, and release invalidates its timer.
        let next = state.get().last_update;
        handle.set_offset(point(px(0.), px(-40.)));
        cx.update(|window, cx| state.notify_drag(next, interval, view.entity_id(), window, cx));
        cx.run_until_parked();
        state.set(state.get().with_unset_drag_pos(Instant::now()));
        handle.set_offset(point(px(0.), px(-50.)));
        cx.update(|_, cx| cx.notify(view.entity_id()));
        assert_eq!(*observed.borrow(), vec![px(-30.), px(-50.)]);
        cx.executor().advance_clock(interval);
        cx.run_until_parked();
        assert_eq!(
            *observed.borrow(),
            vec![px(-30.), px(-50.)],
            "release must not leave a stale trailing notification"
        );
    }

    #[gpui::test]
    fn only_a_scrollbar_that_hides_asks_for_a_redraw_after_the_idle_hold(cx: &mut TestAppContext) {
        #[derive(Clone, Copy, Debug)]
        enum Activity {
            Scroll,
            Hover,
            Drag,
        }

        for mode in [
            ScrollbarMode::Always,
            ScrollbarMode::Hover,
            ScrollbarMode::Scrolling,
        ] {
            for axis in [Axis::Vertical, Axis::Horizontal] {
                for activity in [Activity::Scroll, Activity::Hover, Activity::Drag] {
                    // A hidden Scrolling bar ignores hover on purpose.
                    if mode == ScrollbarMode::Scrolling && matches!(activity, Activity::Hover) {
                        continue;
                    }
                    let handle = TestHandle::new(size(px(500.), px(500.)));
                    let (view, cx) = cx.add_window_view({
                        let handle = handle.clone();
                        move |_, _| ScrollbarHarness {
                            handle,
                            axis: axis.into(),
                            placement: ScrollbarPlacement::default(),
                            mode,
                            scroll_viewport_size: None,
                        }
                    });
                    let redraw = |cx: &mut VisualTestContext| {
                        cx.update(|window, cx| {
                            view.update(cx, |_, cx| cx.notify());
                            window.draw(cx).clear(cx);
                        });
                    };
                    let thumb = if axis.is_vertical() {
                        point(px(95.), px(30.))
                    } else {
                        point(px(30.), px(95.))
                    };
                    redraw(cx);

                    match activity {
                        Activity::Scroll => {
                            cx.simulate_event(ScrollEvent {
                                position: point(px(50.), px(50.)),
                                ..Default::default()
                            });
                            handle.set_offset(point(px(-40.), px(-40.)));
                            redraw(cx);
                        }
                        Activity::Hover => {
                            cx.simulate_mouse_move(thumb, None, Modifiers::default());
                            redraw(cx);
                            cx.simulate_mouse_move(
                                point(px(50.), px(50.)),
                                None,
                                Modifiers::default(),
                            );
                            redraw(cx);
                        }
                        Activity::Drag => {
                            if !mode.is_always() {
                                cx.simulate_event(ScrollEvent {
                                    position: point(px(50.), px(50.)),
                                    ..Default::default()
                                });
                                handle.set_offset(point(px(-40.), px(-40.)));
                                redraw(cx);
                            }
                            cx.simulate_click(thumb, Modifiers::default());
                            assert_eq!(handle.drag_ends.get(), 1, "{mode:?} {axis:?}");
                            cx.simulate_mouse_move(
                                point(px(50.), px(50.)),
                                None,
                                Modifiers::default(),
                            );
                            redraw(cx);
                        }
                    }

                    let notified = Rc::new(Cell::new(0));
                    let _subscription = cx.update(|_, cx| {
                        let notified = notified.clone();
                        cx.observe(&view, move |_, _| notified.set(notified.get() + 1))
                    });
                    cx.executor().advance_clock(DEFAULT_IDLE);
                    cx.run_until_parked();
                    assert_eq!(
                        notified.get() == 0,
                        mode.is_always(),
                        "{mode:?} {axis:?} {activity:?}"
                    );

                    // One that starts hiding within the hold still waits for its end.
                    if mode.is_always() {
                        let next_mode = if axis.is_vertical() {
                            ScrollbarMode::Scrolling
                        } else {
                            ScrollbarMode::Hover
                        };
                        view.update(cx, |view, _| view.mode = next_mode);
                        redraw(cx);
                        notified.set(0);
                        cx.executor().advance_clock(DEFAULT_IDLE);
                        cx.run_until_parked();
                        assert!(notified.get() > 0, "{axis:?} {activity:?} -> {next_mode:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn full_track_thumb_does_not_reset_the_scroll_offset() {
        let geometry =
            ThumbGeometry::new(px(20.), px(40.), px(40.), px(500.), px(0.), px(4.), px(64.));
        let offset = point(px(0.), px(-100.));
        assert_eq!(
            geometry.drag_offset(
                Axis::Vertical,
                point(px(0.), px(50.)),
                point(px(0.), px(8.)),
                offset
            ),
            offset
        );
    }

    #[test]
    fn thumb_geometry_maps_content_viewport_to_padded_track() {
        let geometry =
            ThumbGeometry::new(px(20.), px(96.), px(80.), px(160.), px(0.), px(0.), px(0.));

        assert_eq!(geometry.length, px(48.));
        assert_eq!(geometry.travel, px(48.));
        assert_eq!(geometry.extent, px(80.));
        assert_eq!(geometry.offset(px(68.), px(0.)), px(-80.));

        let barely_overflowing =
            ThumbGeometry::new(px(20.), px(96.), px(80.), px(85.), px(0.), px(0.), px(0.));
        assert_eq!(barely_overflowing.extent, px(5.));
        assert!(barely_overflowing.travel > px(0.));
        assert_eq!(
            barely_overflowing.offset(px(20.) + barely_overflowing.travel, px(0.)),
            px(-5.)
        );
    }

    #[gpui::test]
    fn repeated_touch_and_mouse_drags_keep_the_painted_grab_point(cx: &mut TestAppContext) {
        struct Probe {
            scrollbar: Scrollbar,
            painted: Rc<Cell<Bounds<Pixels>>>,
        }
        impl Element for Probe {
            type RequestLayoutState = ();
            type PrepaintState = PrepaintState;
            fn id(&self) -> Option<ElementId> {
                Element::id(&self.scrollbar)
            }
            fn source_location(&self) -> Option<&'static Location<'static>> {
                None
            }
            fn request_layout(
                &mut self,
                id: Option<&GlobalElementId>,
                inspector: Option<&InspectorElementId>,
                window: &mut Window,
                cx: &mut App,
            ) -> (LayoutId, ()) {
                self.scrollbar.request_layout(id, inspector, window, cx)
            }
            fn prepaint(
                &mut self,
                id: Option<&GlobalElementId>,
                inspector: Option<&InspectorElementId>,
                bounds: Bounds<Pixels>,
                layout: &mut (),
                window: &mut Window,
                cx: &mut App,
            ) -> PrepaintState {
                let state = self
                    .scrollbar
                    .prepaint(id, inspector, bounds, layout, window, cx);
                self.painted.set(state.states[0].thumb_fill_bounds);
                state
            }
            fn paint(
                &mut self,
                id: Option<&GlobalElementId>,
                inspector: Option<&InspectorElementId>,
                bounds: Bounds<Pixels>,
                layout: &mut (),
                state: &mut PrepaintState,
                window: &mut Window,
                cx: &mut App,
            ) {
                self.scrollbar
                    .paint(id, inspector, bounds, layout, state, window, cx);
            }
        }
        struct Root {
            handle: TestHandle,
            painted: Rc<Cell<Bounds<Pixels>>>,
            axis: ScrollbarAxis,
            viewport: Bounds<Pixels>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                div().size(px(400.)).child(Probe {
                    scrollbar: Scrollbar::new(&self.handle)
                        .axis(self.axis)
                        .mode(ScrollbarMode::Always)
                        .viewport_bounds(self.viewport)
                        .styles(|style| {
                            style
                                .thumb(|style| style.inset(px(6.)).min_length(px(64.)))
                                .thumb_active(|style| style.inset(px(3.)).min_length(px(72.)))
                        }),
                    painted: self.painted.clone(),
                })
            }
        }
        for touch in [true, false] {
            for vertical in [true, false] {
                for (origin, viewport_size, content_size) in [
                    (Point::default(), 200., 1000.),
                    (point(px(30.), px(40.)), 240., 500.),
                ] {
                    let handle = TestHandle::new(size(px(content_size), px(content_size)));
                    handle.set_offset(point(px(-100.), px(-100.)));
                    let painted = Rc::new(Cell::new(Bounds::default()));
                    let (_, cx) = cx.add_window_view({
                        let handle = handle.clone();
                        let painted = painted.clone();
                        move |_, _| Root {
                            handle,
                            painted,
                            axis: if vertical {
                                ScrollbarAxis::Vertical
                            } else {
                                ScrollbarAxis::Both
                            },
                            viewport: Bounds::new(
                                origin,
                                size(px(viewport_size), px(viewport_size)),
                            ),
                        }
                    });
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                    let initial = painted.get();
                    let start = initial.center();
                    let grab = if vertical {
                        start.y - initial.origin.y
                    } else {
                        start.x - initial.origin.x
                    };
                    let axis_delta = |value| {
                        if vertical {
                            point(px(0.), px(value))
                        } else {
                            point(px(value), px(0.))
                        }
                    };
                    let axis_value =
                        |point: Point<Pixels>| if vertical { point.y } else { point.x };
                    let started_position = if touch { start + axis_delta(5.) } else { start };
                    if touch {
                        cx.simulate_event(TouchDragEvent {
                            phase: TouchPhase::Started,
                            start_position: start,
                            position: started_position,
                        });
                    } else {
                        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
                    }
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                    assert!(
                        (axis_value(painted.get().origin) + grab - axis_value(started_position))
                            .abs()
                            < px(0.1),
                        "starting must preserve the grab point and first displacement"
                    );
                    let mut reference_offset = px(0.);
                    let mut offset_per_pixel = 0.;
                    for delta in [0., 24., -8., 32., -10., 8., 0.] {
                        let position = start + axis_delta(delta);
                        if touch {
                            cx.simulate_event(TouchDragEvent {
                                phase: TouchPhase::Moved,
                                start_position: start,
                                position,
                            });
                        } else {
                            cx.simulate_mouse_move(
                                position,
                                Some(MouseButton::Left),
                                Modifiers::default(),
                            );
                        }
                        cx.update(|window, cx| window.draw(cx).clear(cx));
                        if delta == 0. {
                            reference_offset = axis_value(handle.offset());
                        }
                        if delta == 24. {
                            offset_per_pixel =
                                (axis_value(handle.offset()) - reference_offset) / px(24.);
                        }
                        let actual = if vertical {
                            painted.get().origin.y + grab
                        } else {
                            painted.get().origin.x + grab
                        };
                        let expected = if vertical { position.y } else { position.x };
                        assert!(
                            (actual - expected).abs() < px(0.1),
                            "touch={touch} vertical={vertical} delta={delta}: painted grab {actual:?}, pointer {expected:?}"
                        );
                    }
                    // Release contains a final displacement without an intervening move.
                    let expected_offset = reference_offset + px(12.) * offset_per_pixel;
                    if touch {
                        cx.simulate_event(TouchDragEvent {
                            phase: TouchPhase::Ended,
                            start_position: start,
                            position: start + axis_delta(12.),
                        });
                    } else {
                        cx.simulate_mouse_up(
                            start + axis_delta(12.),
                            MouseButton::Left,
                            Modifiers::default(),
                        );
                    }
                    assert!(
                        (axis_value(handle.offset()) - expected_offset).abs() < px(0.1),
                        "release must flush the last displacement"
                    );
                    let released_offset = handle.offset();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                    assert_eq!(
                        handle.offset(),
                        released_offset,
                        "leaving active styling must not scroll"
                    );
                }
            }
        }
    }

    #[gpui::test]
    fn touch_thumb_drag_moves_down_and_cancel_releases_handle(cx: &mut TestAppContext) {
        let (cx, handle) = harness(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarMode::Always,
            size(px(100.), px(500.)),
        );
        let start_position = point(px(95.), px(20.));
        for (phase, position) in [
            (TouchPhase::Started, start_position),
            (TouchPhase::Moved, point(px(95.), px(45.))),
            (TouchPhase::Cancelled, point(px(95.), px(45.))),
        ] {
            cx.simulate_event(TouchDragEvent {
                phase,
                start_position,
                position,
            });
        }
        assert!(
            handle.offset().y < px(0.),
            "thumb down must scroll toward later content"
        );
        assert_eq!(handle.offset().x, px(0.));
        assert_eq!(handle.drag_starts.get(), 1);
        assert_eq!(handle.drag_ends.get(), 1);
    }

    #[gpui::test]
    fn thumb_drag_notifies_handle_start_and_end(cx: &mut TestAppContext) {
        let (cx, handle) = harness(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarMode::Always,
            size(px(100.), px(500.)),
        );
        cx.simulate_mouse_down(
            point(px(95.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(95.), px(70.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(95.), px(70.)),
            MouseButton::Left,
            Modifiers::default(),
        );

        assert_eq!(handle.drag_starts.get(), 1);
        assert_eq!(handle.drag_ends.get(), 1);
    }

    #[gpui::test]
    fn only_the_primary_button_drags_or_jumps(cx: &mut TestAppContext) {
        let (cx, handle) = harness(
            cx,
            ScrollbarAxis::Vertical,
            ScrollbarMode::Always,
            size(px(100.), px(500.)),
        );
        for button in [MouseButton::Right, MouseButton::Middle] {
            // Thumb press, then the track.
            for y in [px(20.), px(80.)] {
                cx.simulate_mouse_down(point(px(95.), y), button, Modifiers::default());
                cx.simulate_mouse_up(point(px(95.), y), button, Modifiers::default());
            }
        }
        assert_eq!(handle.drag_starts.get(), 0);
        assert_eq!(handle.offset(), Point::default());

        // A secondary release does not end a primary drag.
        cx.simulate_mouse_down(
            point(px(95.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(95.), px(20.)),
            MouseButton::Right,
            Modifiers::default(),
        );
        assert_eq!(handle.drag_ends.get(), 0);
        cx.simulate_mouse_up(
            point(px(95.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(handle.drag_ends.get(), 1);
    }

    #[gpui::test]
    fn horizontal_only_overflow_uses_the_full_track(cx: &mut TestAppContext) {
        struct Probe {
            scrollbar: Scrollbar,
            thumb: Rc<Cell<Bounds<Pixels>>>,
        }
        impl Element for Probe {
            type RequestLayoutState = ();
            type PrepaintState = PrepaintState;
            fn id(&self) -> Option<ElementId> {
                Element::id(&self.scrollbar)
            }
            fn source_location(&self) -> Option<&'static Location<'static>> {
                None
            }
            fn request_layout(
                &mut self,
                id: Option<&GlobalElementId>,
                inspector: Option<&InspectorElementId>,
                window: &mut Window,
                cx: &mut App,
            ) -> (LayoutId, ()) {
                self.scrollbar.request_layout(id, inspector, window, cx)
            }
            fn prepaint(
                &mut self,
                id: Option<&GlobalElementId>,
                inspector: Option<&InspectorElementId>,
                bounds: Bounds<Pixels>,
                layout: &mut (),
                window: &mut Window,
                cx: &mut App,
            ) -> PrepaintState {
                let state = self
                    .scrollbar
                    .prepaint(id, inspector, bounds, layout, window, cx);
                self.thumb.set(state.states[0].thumb_fill_bounds);
                state
            }
            fn paint(
                &mut self,
                id: Option<&GlobalElementId>,
                inspector: Option<&InspectorElementId>,
                bounds: Bounds<Pixels>,
                layout: &mut (),
                state: &mut PrepaintState,
                window: &mut Window,
                cx: &mut App,
            ) {
                self.scrollbar
                    .paint(id, inspector, bounds, layout, state, window, cx);
            }
        }
        struct Root {
            handle: TestHandle,
            thumb: Rc<Cell<Bounds<Pixels>>>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                div().size(px(100.)).child(Probe {
                    scrollbar: Scrollbar::new(&self.handle)
                        .axis(ScrollbarAxis::Both)
                        .mode(ScrollbarMode::Always),
                    thumb: self.thumb.clone(),
                })
            }
        }

        // Only the horizontal axis overflows, so no vertical scrollbar is
        // shown and the horizontal track keeps the full 100px width.
        let handle = TestHandle::new(size(px(500.), px(100.)));
        handle.set_offset(point(px(-400.), px(0.)));
        let thumb = Rc::new(Cell::new(Bounds::default()));
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            let thumb = thumb.clone();
            move |_, _| Root { handle, thumb }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // At the content end the thumb ends at the track end, one inset in.
        assert_eq!(thumb.get().right(), px(96.));
    }

    const MODES: [ScrollbarMode; 3] = [
        ScrollbarMode::Always,
        ScrollbarMode::Hover,
        ScrollbarMode::Scrolling,
    ];

    struct DragHarness {
        handle: TestHandle,
        mode: ScrollbarMode,
        takes_release: Rc<Cell<bool>>,
    }

    impl Render for DragHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            let takes_release = self.takes_release.clone();
            div()
                .relative()
                .size(px(100.))
                .capture_any_mouse_up(move |_, _, cx| {
                    if takes_release.get() {
                        cx.stop_propagation();
                    }
                })
                .child(Scrollbar::new(&self.handle).mode(self.mode))
        }
    }

    struct HeldThumb {
        axis: Axis,
        handle: TestHandle,
        view: Entity<DragHarness>,
        takes_release: Rc<Cell<bool>>,
    }

    impl HeldThumb {
        fn at(&self, along: f32) -> Point<Pixels> {
            if self.axis.is_vertical() {
                point(px(95.), px(along))
            } else {
                point(px(along), px(95.))
            }
        }

        fn redraw(&self, cx: &mut VisualTestContext) {
            cx.update(|window, cx| {
                self.view.update(cx, |_, cx| cx.notify());
                window.draw(cx).clear(cx);
            });
        }

        fn end_overflow(&self, cx: &mut VisualTestContext) {
            self.handle.content_size.set(if self.axis.is_vertical() {
                size(px(500.), px(100.))
            } else {
                size(px(100.), px(500.))
            });
            self.redraw(cx);
        }
    }

    fn show_thumb(
        cx: &mut TestAppContext,
        axis: Axis,
        mode: ScrollbarMode,
        hold: bool,
    ) -> (&mut VisualTestContext, HeldThumb) {
        let handle = TestHandle::new(size(px(500.), px(500.)));
        let takes_release = Rc::new(Cell::new(false));
        let (view, cx) = cx.add_window_view({
            let handle = handle.clone();
            let takes_release = takes_release.clone();
            move |_, _| DragHarness {
                handle,
                mode,
                takes_release,
            }
        });
        let thumb = HeldThumb {
            axis,
            handle,
            view,
            takes_release,
        };
        thumb.redraw(cx);

        // Scroll and hover so the thumb is visible in every mode.
        cx.simulate_event(ScrollEvent {
            position: point(px(50.), px(50.)),
            ..Default::default()
        });
        thumb.handle.set_offset(point(px(-40.), px(-40.)));
        thumb.redraw(cx);
        cx.simulate_mouse_move(thumb.at(30.), None, Modifiers::default());
        thumb.redraw(cx);
        if hold {
            cx.simulate_mouse_down(thumb.at(30.), MouseButton::Left, Modifiers::default());
            thumb.redraw(cx);
            assert_eq!(thumb.handle.drag_starts.get(), 1, "{axis:?} {mode:?}");
            assert_eq!(thumb.handle.drag_ends.get(), 0, "{axis:?} {mode:?}");
        }
        (cx, thumb)
    }

    #[gpui::test]
    fn a_thumb_drag_ends_when_its_axis_stops_overflowing(cx: &mut TestAppContext) {
        for mode in MODES {
            for axis in [Axis::Vertical, Axis::Horizontal] {
                let (cx, thumb) = show_thumb(cx, axis, mode, true);
                let overflowing = thumb.handle.content_size();

                thumb.end_overflow(cx);
                assert_eq!(thumb.handle.drag_ends.get(), 1, "{axis:?} {mode:?}");
                cx.simulate_mouse_up(thumb.at(30.), MouseButton::Left, Modifiers::default());

                // The thumb that comes back is not held.
                thumb.handle.content_size.set(overflowing);
                thumb.redraw(cx);
                let offset = thumb.handle.offset();
                cx.simulate_mouse_move(
                    thumb.at(40.),
                    Some(MouseButton::Left),
                    Modifiers::default(),
                );
                cx.simulate_mouse_up(thumb.at(40.), MouseButton::Left, Modifiers::default());
                assert_eq!(thumb.handle.offset(), offset, "{axis:?} {mode:?}");
                assert_eq!(thumb.handle.drag_ends.get(), 1, "{axis:?} {mode:?}");
            }
        }
    }

    #[gpui::test]
    fn a_thumb_drag_whose_release_was_missed_ends_at_the_next_move(cx: &mut TestAppContext) {
        for mode in MODES {
            for axis in [Axis::Vertical, Axis::Horizontal] {
                let (cx, thumb) = show_thumb(cx, axis, mode, true);
                let start = thumb.handle.offset();
                cx.simulate_mouse_move(
                    thumb.at(35.),
                    Some(MouseButton::Left),
                    Modifiers::default(),
                );
                let dragged = thumb.handle.offset();
                assert_ne!(dragged, start, "{axis:?} {mode:?}");
                thumb.takes_release.set(true);
                cx.simulate_mouse_up(thumb.at(35.), MouseButton::Left, Modifiers::default());
                thumb.takes_release.set(false);
                thumb.redraw(cx);
                let notified = Rc::new(Cell::new(0));
                let _subscription = cx.update(|_, cx| {
                    let notified = notified.clone();
                    cx.observe(&thumb.view, move |_, _| notified.set(notified.get() + 1))
                });

                // Still over the thumb, so only the end of the drag asks for a frame.
                cx.simulate_mouse_move(thumb.at(38.), None, Modifiers::default());
                assert_eq!(thumb.handle.drag_ends.get(), 1, "{axis:?} {mode:?}");
                assert_eq!(notified.get(), 1, "{axis:?} {mode:?}");

                thumb.redraw(cx);
                cx.simulate_mouse_move(
                    thumb.at(45.),
                    Some(MouseButton::Left),
                    Modifiers::default(),
                );
                cx.simulate_mouse_up(thumb.at(45.), MouseButton::Left, Modifiers::default());
                assert_eq!(thumb.handle.offset(), dragged, "{axis:?} {mode:?}");
                assert_eq!(thumb.handle.drag_ends.get(), 1, "{axis:?} {mode:?}");
            }
        }
    }

    #[gpui::test]
    fn the_other_scrollbar_hides_after_an_axis_loses_its_overflow(cx: &mut TestAppContext) {
        const IDLE: Duration = Duration::from_millis(10);
        for drags in [false, true] {
            let (cx, thumb) = show_thumb(cx, Axis::Vertical, ScrollbarMode::Scrolling, drags);
            cx.update(|_, cx| {
                crate::Theme::global_mut(cx).scrollbar = crate::ScrollbarTheme::new()
                    .with_motion(ScrollbarMotion::default().with_idle(IDLE))
            });

            thumb.end_overflow(cx);
            // The hold reads the wall clock and its timer the test clock.
            std::thread::sleep(IDLE * 2);
            cx.executor().advance_clock(DEFAULT_IDLE);
            cx.run_until_parked();

            let offset = thumb.handle.offset();
            cx.simulate_click(point(px(80.), px(95.)), Modifiers::default());
            assert_eq!(thumb.handle.offset(), offset, "drags={drags}");
        }
    }

    #[gpui::test]
    fn a_mouse_move_does_not_end_a_touch_drag(cx: &mut TestAppContext) {
        for axis in [Axis::Vertical, Axis::Horizontal] {
            let (cx, thumb) = show_thumb(cx, axis, ScrollbarMode::Always, false);
            let touch = |phase, along, cx: &mut VisualTestContext| {
                cx.simulate_event(TouchDragEvent {
                    phase,
                    start_position: thumb.at(30.),
                    position: thumb.at(along),
                })
            };
            touch(TouchPhase::Started, 30., cx);
            cx.simulate_mouse_move(thumb.at(60.), None, Modifiers::default());
            assert_eq!(thumb.handle.drag_ends.get(), 0, "{axis:?}");

            let offset = thumb.handle.offset();
            touch(TouchPhase::Moved, 40., cx);
            assert_ne!(thumb.handle.offset(), offset, "{axis:?}");
            touch(TouchPhase::Ended, 40., cx);
            assert_eq!(thumb.handle.drag_ends.get(), 1, "{axis:?}");

            // A later mouse drag whose release is missed still ends on mouse move.
            thumb.redraw(cx);
            cx.simulate_mouse_down(thumb.at(40.), MouseButton::Left, Modifiers::default());
            thumb.redraw(cx);
            thumb.takes_release.set(true);
            cx.simulate_mouse_up(thumb.at(40.), MouseButton::Left, Modifiers::default());
            thumb.takes_release.set(false);
            cx.simulate_mouse_move(thumb.at(60.), None, Modifiers::default());
            assert_eq!(thumb.handle.drag_ends.get(), 2, "{axis:?}");
        }
    }

    #[gpui::test]
    fn a_window_resize_that_fits_the_list_ends_its_thumb_drag(cx: &mut TestAppContext) {
        struct ListHarness(ListState);
        impl Render for ListHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                div()
                    .relative()
                    .size_full()
                    .child(
                        list(self.0.clone(), |_, _, _| {
                            div().h(px(50.)).w_full().into_any_element()
                        })
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&self.0).mode(ScrollbarMode::Always))
            }
        }

        let state = ListState::new(10, ListAlignment::Top, px(1000.));
        let (_, cx) = cx.add_window_view(|_, _| ListHarness(state.clone()));
        cx.simulate_resize(size(px(100.), px(100.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_down(
            point(px(95.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert!(state.is_scrollbar_dragging());

        cx.simulate_resize(size(px(100.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(!state.is_scrollbar_dragging());
    }
}
